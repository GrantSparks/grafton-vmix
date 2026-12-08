#!/usr/bin/env python3
"""Capture exact vMix TCP evidence. Read-only unless given an explicit drive
mode; drive only a disposable vMix (see docs/simulator.md)."""
import argparse
import base64
import datetime
import hashlib
import json
import gzip
import math
import ntpath
import shlex
import socket
import subprocess
import sys
import time
import uuid
import xml.etree.ElementTree as ET
from pathlib import Path

MAX_BODY = 16 * 1024 * 1024
# The host every manifest records, whatever address the capture connected to,
# so a reviewed capture can join the public corpus without editing.
MANIFEST_HOST = 'vmix.example'


def write_transcript(output, transcript):
    data = (json.dumps(transcript, indent=2) + '\n').encode('utf-8')
    with (output / 'transcript.json.gz').open('xb') as destination:
        destination.write(gzip.compress(data, mtime=0))


class Connection:
    """One vMix TCP connection that records every byte it sends and receives.

    Every read has a deadline: a command's reply must be complete within
    `timeout` seconds of sending it, so a peer that stalls or trickles bytes
    cannot hold a capture open. A line cut short by the peer is recorded as
    `partial` (or `eof` when nothing arrived), and bytes still unread at close
    as `unconsumed`. Connections given the same `origin` share one clock."""

    def __init__(self, host, port, timeout, transcript, identity, origin=None):
        self.socket = socket.create_connection((host, port), timeout)
        self.timeout = timeout
        self.buffer = bytearray()
        self.transcript = transcript
        self.identity = identity
        self.origin = time.monotonic_ns() if origin is None else origin
        try:
            self.line('banner')
        except BaseException:
            self.close()
            raise

    def record(self, direction, kind, data):
        self.transcript.append(dict(connection=self.identity, elapsedNs=time.monotonic_ns() - self.origin,
                                    direction=direction, kind=kind,
                                    base64=base64.b64encode(data).decode('ascii')))

    def _receive(self, deadline):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError('TCP read deadline expired')
        self.socket.settimeout(remaining)
        data = self.socket.recv(65536)
        self.buffer.extend(data)
        return bool(data)

    def readline(self, deadline):
        """One line through its LF, or what arrived before EOF or the size limit."""
        while True:
            end = self.buffer.find(b'\n', 0, MAX_BODY + 1)
            if end >= 0:
                return self._take(end + 1)
            if len(self.buffer) > MAX_BODY or not self._receive(deadline):
                return self._take(min(len(self.buffer), MAX_BODY + 1))

    def _take(self, length):
        data = bytes(self.buffer[:length])
        del self.buffer[:length]
        return data

    def line(self, kind='reply', deadline=None):
        if deadline is None:
            deadline = time.monotonic() + self.timeout
        data = self.readline(deadline)
        if not data.endswith(b'\r\n') or len(data) > MAX_BODY:
            self.record('received', 'partial' if data else 'eof', data)
            raise ValueError('incomplete or oversized TCP line')
        self.record('received', kind, data)
        return data

    def command(self, command):
        deadline = time.monotonic() + self.timeout
        data = command.encode('utf-8') + b'\r\n'
        self.record('sent', 'command', data)
        self.socket.settimeout(self.timeout)
        self.socket.sendall(data)
        expected = data.split(b' ', 1)[0].strip()
        while True:
            if time.monotonic() >= deadline:
                raise TimeoutError(f'TCP reply deadline expired for {command}')
            reply = self.line(deadline=deadline)
            prefix = reply.split(b' ', 1)[0]
            if prefix != expected:
                self.transcript[-1]['kind'] = 'event'
                continue
            if expected == b'XML' and reply.startswith(b'XML ') and not reply.startswith(b'XML ER'):
                length = int(reply[4:].strip())
                if not 0 <= length <= MAX_BODY:
                    raise ValueError('XML length outside capture bounds')
                while len(self.buffer) < length:
                    if not self._receive(deadline):
                        raise ValueError('truncated XML body')
                body = self._take(length)
                self.record('received', 'xmlBody', body)
                return body
            return reply

    def observe(self, deadline):
        """Record pushed TALLY and ACTS lines until the deadline."""
        while time.monotonic() < deadline:
            try:
                event = self.line('event', deadline)
            except TimeoutError:
                return
            if not event.startswith((b'TALLY ', b'ACTS ')):
                raise ValueError(f'unexpected unsolicited TCP line: {event!r}')

    def close(self):
        if self.buffer:
            self.record('received', 'unconsumed', self._take(len(self.buffer)))
        self.socket.close()


DISPOSABLE_PREFIX = 'disposable-capture-'


class RestoreFailed(ValueError):
    """The switcher state was not restored, or restoration could not be verified."""


def parse_state(body, buses=True):
    """Parse an XML document and check the structure the driving modes read."""
    root = ET.fromstring(body)
    if root.tag != 'vmix':
        raise ValueError('XML document is not a vMix state document')
    if root.find('inputs') is None:
        raise ValueError('XML document has no <inputs> element')
    if buses and not (root.findtext('active') and root.findtext('preview')):
        raise ValueError('XML document has no <active> or <preview> input')
    return root


def require_outputs_idle(root):
    for name in ('recording', 'streaming'):
        if root.findtext(name) != 'False':
            raise ValueError(f'capture refused: <{name}> must be present and False, found {root.findtext(name)!r}')


def require_scratch(root, required_inputs=()):
    """Safety interlock shared by every mode that sends FUNCTION.

    Call it on the first XML document, before the first FUNCTION."""
    preset = root.findtext('preset') or ''
    if not ntpath.basename(preset).startswith(DISPOSABLE_PREFIX):
        raise ValueError(f'capture refused: preset {preset!r} is not a saved scratch preset '
                         f'named {DISPOSABLE_PREFIX}*; drive only a disposable vMix')
    require_outputs_idle(root)
    present = {item.get('number') for item in root.findall('inputs/input')}
    missing = [number for number in required_inputs if str(number) not in present]
    if missing:
        raise ValueError('capture refused: the scratch preset lacks hard-coded input numbers '
                         + ', '.join(str(number) for number in missing))


def start_session(host, port, output, timeout, check, buses=True):
    """Connect and read the first XML. Run check(root) before anything is sent
    or written; close the connection on refusal. Create the output directory
    only after the check passes."""
    if output.exists():
        raise ValueError('capture output must be a new directory')
    transcript = []
    connection = Connection(host, port, timeout, transcript, 1)
    try:
        body = connection.command('XML')
        root = parse_state(body, buses)
        check(root)
        output.mkdir(parents=True, exist_ok=False)
    except BaseException:
        connection.close()
        raise
    return connection, transcript, body, root


def finish(output, connection, transcript, manifest, restore):
    """Run from a finally block. Restore, close, then write manifest.json
    before transcript.json.gz. restore() must raise unless restoration was
    verified. A failed restoration raises RestoreFailed from the restore error;
    an error already in flight stays attached as its context."""
    failure = None
    try:
        restore()
    except BaseException as error:
        failure = error
    manifest['restored'] = failure is None
    secondary = []
    for step in (connection.close,
                 lambda: (output / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n'),
                 lambda: write_transcript(output, transcript)):
        try:
            step()
        except Exception as error:
            secondary.append(error)
    for error in secondary:
        print(f'vMix capture: cleanup error: {error!r}', file=sys.stderr)
    if failure is not None:
        raise RestoreFailed(f'switcher state was NOT restored; inspect {output}') from failure
    if secondary and sys.exc_info()[1] is None:
        raise secondary[0]


def capture(host, port, output, timeout):
    output.mkdir(parents=True, exist_ok=False)
    transcript = []
    connections = []
    manifest = dict(schemaVersion=1, capturedAt=datetime.datetime.now(datetime.timezone.utc).isoformat(),
                    host=MANIFEST_HOST, port=port, mode='readOnly', completed=False,
                    scenarios=[], uncharacterised=['mutating functions', 'apply timing', 'recording',
                    'configured stingers', 'master/headphones gain curve', 'overlay toggle',
                    'title inputs', 'replay', 'project changes', 'malformed requests',
                    'connection limit', 'idle timeout'])
    try:
        for identity in (1, 2):
            connections.append(Connection(host, port, timeout, transcript, identity))
        first, second = connections
        commands = ['VERSION', 'XML', 'XMLTEXT vmix/version', 'XMLTEXT vmix/preset',
                    'XMLTEXT vmix/inputs/input[1]/@title', 'TALLY', 'ACTS Input',
                    'ACTS InputPreview', 'ACTS Overlay1', 'SUBSCRIBE TALLY',
                    'SUBSCRIBE ACTS', 'UNSUBSCRIBE TALLY', 'UNSUBSCRIBE ACTS', 'XML']
        for index, command in enumerate(commands):
            reply = first.command(command)
            manifest['scenarios'].append(dict(command=command, connection=1))
            if command == 'XML':
                (output / f'state-{index:02}.xml').write_bytes(reply)
        second.command('VERSION')
        (output / 'second-connection.xml').write_bytes(second.command('XML'))
        manifest['scenarios'].append(dict(command='VERSION, XML', connection=2))
        manifest['completed'] = True
    finally:
        for connection in connections:
            connection.close()
        try:
            (output / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
        finally:
            write_transcript(output, transcript)
    return manifest


def normalise_xml(body):
    root = ET.fromstring(body)
    for element in root.iter():
        for name in list(element.attrib):
            if name.startswith('meterF'):
                del element.attrib[name]
    return ET.tostring(root)


def fader_level(gain):
    """The fader position that SetVolume and its kin take for an XML gain."""
    return 100 * (float(gain) / 100) ** .25


def audio_gains(state):
    """The input, master and headphones gains of a document."""
    gains = [item.get('volume') for item in state.findall('inputs/input') if item.get('volume') is not None]
    master = state.find('audio/master')
    if master is not None:
        gains.extend(master.get(name) for name in ('volume', 'headphonesVolume') if master.get(name) is not None)
    return gains


def require_integer_levels(gains):
    """Refuse a baseline whose gains integer fader controls cannot restore exactly."""
    if any(abs(fader_level(gain) - round(fader_level(gain))) > .001 for gain in gains):
        raise ValueError('baseline audio level cannot be restored exactly through integer controls')


def audio_buses(state):
    """The auxiliary bus elements of a document, <busA> to <busG>."""
    audio = state.find('audio')
    if audio is None:
        return []
    return [element for element in audio if len(element.tag) == 4 and element.tag[:3] == 'bus'
            and element.tag[3] in 'ABCDEFG']


def bus_letters(text):
    """The bus letters of an audiobusses attribute, such as M,A."""
    return {letter for letter in (text or '') if letter not in ', '}


def audio_corrections(baseline, state):
    """The functions that bring the audio of document state back to that of
    document baseline: input levels, mutes, solos, PFL and bus routing, then
    the master and auxiliary buses. Levels go through integer fader values,
    so the baseline must pass require_integer_levels."""
    commands = []
    for item in baseline.findall('inputs/input'):
        number = item.get('number')
        now = state.find(f"inputs/input[@number='{number}']")
        if now is None:
            raise ValueError(f'Input {number} is missing and cannot be restored')
        def changed(name):
            return item.get(name) is not None and now.get(name) != item.get(name)
        if changed('volume'):
            commands.append(f'SetVolume Input={number}&Value={fader_level(item.get("volume")):g}')
        if changed('muted'):
            commands.append(('AudioOff' if item.get('muted') == 'True' else 'AudioOn') + f' Input={number}')
        if changed('solo'):
            commands.append(('SoloOn' if item.get('solo') == 'True' else 'SoloOff') + f' Input={number}')
        if changed('soloPFL'):
            # SoloPFL toggles the one input it names (solo-pfl in gaps-20261206).
            commands.append(f'SoloPFL Input={number}')
        if item.get('audiobusses') is not None:
            was, is_ = bus_letters(item.get('audiobusses')), bus_letters(now.get('audiobusses'))
            commands.extend(f'AudioBusOn Input={number}&Value={letter}' for letter in sorted(was - is_))
            commands.extend(f'AudioBusOff Input={number}&Value={letter}' for letter in sorted(is_ - was))
    master, now = baseline.find('audio/master'), state.find('audio/master')
    if master is not None:
        if now is None:
            raise ValueError('master audio is missing and cannot be restored')
        for attribute, name in (('volume', 'SetMasterVolume'), ('headphonesVolume', 'SetHeadphonesVolume')):
            if master.get(attribute) is not None and now.get(attribute) != master.get(attribute):
                commands.append(f'{name} Value={fader_level(master.get(attribute)):g}')
        if master.get('muted') is not None and now.get('muted') != master.get('muted'):
            commands.append('MasterAudioOff' if master.get('muted') == 'True' else 'MasterAudioOn')
    for bus in audio_buses(baseline):
        letter, now = bus.tag[3], state.find('audio/' + bus.tag)
        if now is None:
            raise ValueError(f'<{bus.tag}> is missing and cannot be restored')
        if bus.get('volume') is not None and now.get('volume') != bus.get('volume'):
            commands.append(f'SetBus{letter}Volume Value={fader_level(bus.get("volume")):g}')
        if bus.get('muted') is not None and now.get('muted') != bus.get('muted'):
            commands.append(('BusXAudioOff' if bus.get('muted') == 'True' else 'BusXAudioOn') + f' Value={letter}')
    return commands


def await_document(connection, predicate, seconds=6):
    """Poll XML until predicate(root) holds and return that document."""
    deadline = time.monotonic() + seconds
    while True:
        body = connection.command('XML')
        if predicate(ET.fromstring(body)):
            return body
        if time.monotonic() >= deadline:
            raise ValueError('switcher did not reach the requested restored state')
        time.sleep(.05)


def restore_audio(connection, baseline, baseline_body, state, output, mode):
    """Send audio_corrections for state, then poll XML for up to 3 seconds
    until it equals the baseline, meters aside, and return that document.
    On a mismatch write restore-mismatch.xml and raise."""
    for command in audio_corrections(baseline, state):
        connection.command('FUNCTION ' + command)
    deadline = time.monotonic() + 3
    while True:
        closing = connection.command('XML')
        if normalise_xml(closing) == normalise_xml(baseline_body):
            return closing
        if time.monotonic() >= deadline:
            (output / 'restore-mismatch.xml').write_bytes(closing)
            raise ValueError(f'{mode} restoration verification failed; inspect restore-mismatch.xml')
        time.sleep(.1)


def drive_output_edges(host, port, output, timeout, streaming_unconfigured):
    """Capture output changes on a verified disposable Colour preset."""
    def check(initial):
        require_scratch(initial)
        inputs = initial.findall('inputs/input')
        if (not inputs or any(item.get('type') != 'Colour' for item in inputs)
                or initial.findtext('active') == initial.findtext('preview')
                or initial.findtext('fadeToBlack') != 'False'
                or any(o.text for o in initial.findall('overlays/overlay'))):
            raise ValueError('output capture requires a saved scratch Colour preset with distinct buses, empty overlays and inactive outputs')

    connection, transcript, starting, initial = start_session(host, port, output, timeout, check)
    manifest = dict(schemaVersion=1, mode='driveOutputEdges', completed=False,
                    restored=False, streamingUnconfigured=streaming_unconfigured,
                    scenarios=[])
    baseline = starting
    active, preview = initial.findtext('active'), initial.findtext('preview')

    def read():
        body = connection.command('XML')
        return body, ET.fromstring(body)

    def catalog(state):
        return (state.findtext('preset'), [dict(item.attrib) for item in state.findall('inputs/input')])

    def function(name):
        reply = connection.command('FUNCTION ' + name)
        if not reply.startswith(b'FUNCTION OK '):
            raise ValueError(f'{name} was rejected: {reply!r}')

    def restore():
        body, current = read()
        if catalog(current) != catalog(initial):
            raise ValueError('fixture identity changed while capturing output edges')
        if current.findtext('streaming') == 'True' and streaming_unconfigured:
            function('StopStreaming')
        if current.findtext('fadeToBlack') != initial.findtext('fadeToBlack'):
            function('FadeToBlack')
        if any(o.text for o in current.findall('overlays/overlay')):
            function('OverlayInputAllOff')
        if current.findtext('active') != active:
            function('CutDirect Input=' + active)
        if current.findtext('preview') != preview:
            function('PreviewInput Input=' + preview)
        deadline = time.monotonic() + 4
        while normalise_xml(body) != normalise_xml(baseline):
            if time.monotonic() >= deadline:
                (output / 'restore-mismatch.xml').write_bytes(body)
                raise ValueError('output edge capture did not restore the starting XML')
            time.sleep(.04)
            body, _ = read()
        return body

    try:
        (output / 'baseline.xml').write_bytes(baseline)
        connection.command('SUBSCRIBE TALLY')
        connection.command('SUBSCRIBE ACTS')
        cases = [
            ('cut-swap', 'Cut', None, lambda state: state.findtext('active') == preview and state.findtext('preview') == active),
            ('overlay-off', 'OverlayInput1Off', 'OverlayInput1In Input=' + preview,
             lambda state: not state.findtext("overlays/overlay[@number='1']")),
            ('fade-black-on', 'FadeToBlack', None, lambda state: state.findtext('fadeToBlack') == 'True'),
            ('fade-black-off', 'FadeToBlack', 'FadeToBlack', lambda state: state.findtext('fadeToBlack') == 'False'),
        ]
        if streaming_unconfigured:
            cases.extend((
                ('streaming-start-unconfigured', 'StartStreaming', None, lambda state: state.findtext('streaming') == 'False'),
                ('streaming-stop-idle', 'StopStreaming', None, lambda state: state.findtext('streaming') == 'False'),
            ))
        for label, command, setup, reached in cases:
            if setup is not None:
                function(setup)
                deadline = time.monotonic() + 3
                while reached(read()[1]):
                    if time.monotonic() >= deadline:
                        raise ValueError(f'{label} fixture setup did not apply')
                    time.sleep(.04)
            begin = len(transcript)
            function(command)
            reply_at = time.monotonic_ns()
            samples = []
            for delay in (0, .025, .1, .25, .65, 1.15):
                remaining = delay - (time.monotonic_ns() - reply_at) / 1_000_000_000
                if remaining > 0:
                    time.sleep(remaining)
                body, state = read()
                if label.startswith('streaming-') and state.findtext('streaming') != 'False':
                    raise ValueError(f'{label} showed active streaming')
                filename = f'{label}-{len(samples)}.xml'
                (output / filename).write_bytes(body)
                samples.append(dict(file=filename, elapsedNs=time.monotonic_ns()-reply_at))
            if not reached(state):
                raise ValueError(f'{label} did not reach its expected state')
            end = len(transcript)
            restore()
            manifest['scenarios'].append(dict(name=label, command=command, setup=setup,
                                               snapshots=samples, transcriptStart=begin,
                                               transcriptEnd=end, restored=True))
        manifest['completed'] = True
    finally:
        finish(output, connection, transcript, manifest,
               lambda: (output / 'restored.xml').write_bytes(restore()))
    return manifest


def drive(host, port, output, timeout):
    def check(state):
        require_scratch(state, (1, 3))
        # Exact restoration uses the integer control scale accepted by vMix.
        require_integer_levels(audio_gains(state))

    connection, transcript, baseline, root = start_session(host, port, output, timeout, check)
    (output / 'baseline.xml').write_bytes(baseline)
    active, preview = root.findtext('active'), root.findtext('preview')
    inputs = root.find('inputs')
    measured = []
    def function(name, params=''):
        reply = connection.command('FUNCTION ' + name + (' ' + params if params else ''))
        return reply.decode().strip()
    def restore():
        function('CutDirect', 'Input=' + active)
        await_document(connection, lambda state: state.findtext('active') == active)
        function('PreviewInput', 'Input=' + preview)
        await_document(connection, lambda state: state.findtext('preview') == preview)
        for item in inputs:
            gain = item.get('volume')
            if gain is not None:
                function('SetVolume', f'Input={item.get("number")}&Value={fader_level(gain):g}')
                function('AudioOff' if item.get('muted') == 'True' else 'AudioOn', 'Input=' + item.get('number'))
        master = root.find('audio/master')
        if master is not None:
            for attribute, name in [('volume', 'SetMasterVolume'), ('headphonesVolume', 'SetHeadphonesVolume')]:
                if master.get(attribute) is not None:
                    function(name, f'Value={fader_level(master.get(attribute)):g}')
        time.sleep(.1)
        closing = connection.command('XML')
        if normalise_xml(baseline) != normalise_xml(closing):
            (output / 'restore-mismatch.xml').write_bytes(closing)
            raise ValueError('restoration verification failed; inspect restore-mismatch.xml')
        return closing
    cases = [('unknown-function', 'UnknownCaptureProbe', ''),
             ('missing-preview-input', 'PreviewInput', 'Input=99'),
             ('preview', 'PreviewInput', 'Input=3'),
             ('cut', 'CutDirect', 'Input=3'),
             ('fade', 'Fade', 'Input=3&Duration=2000'),
             ('merge', 'Merge', 'Input=3&Duration=200'),
             ('zoom', 'Zoom', 'Input=3&Duration=200'),
             ('wipe', 'Wipe', 'Input=3&Duration=200'),
             ('slide', 'Slide', 'Input=3&Duration=200'),
             ('slot-ignores-parameters', 'Transition2', 'Input=3&Duration=2000'),
             ('stinger-unconfigured', 'Stinger1', 'Input=3'),
             ('volume', 'SetVolume', 'Input=1&Value=50'),
             ('volume-fade-invalid', 'SetVolumeFade', 'Input=1&Value=50&Duration=200'),
             ('volume-fade', 'SetVolumeFade', 'Input=1&Value=50%2C200'),
             ('master-volume', 'SetMasterVolume', 'Value=50'),
             ('headphones-volume', 'SetHeadphonesVolume', 'Value=50')]
    manifest = dict(schemaVersion=1, mode='drive', host=MANIFEST_HOST, port=port, scenarios=measured, completed=False)
    try:
        for label, name, params in cases:
            begin = time.monotonic_ns()
            reply = function(name, params)
            snapshots = []
            for delay in (0, .05, .2, 1, 1.1):
                time.sleep(delay)
                body = connection.command('XML')
                path = f'{label}-{len(snapshots)}.xml'
                (output / path).write_bytes(body)
                snapshots.append(dict(file=path, elapsedNs=time.monotonic_ns()-begin))
            restore()
            measured.append(dict(name=label, function=name, parameters=params, reply=reply, snapshots=snapshots, restored=True))
        manifest['completed'] = True
    finally:
        finish(output, connection, transcript, manifest,
               lambda: (output / 'restored.xml').write_bytes(restore()))
    return manifest


def drive_events(host, port, output, timeout):
    def check(state):
        require_scratch(state, (3, 4, 5))
        if any(element.text for element in state.findall('overlays/overlay')):
            raise ValueError('event capture requires initially empty overlays')

    connection, transcript, baseline, root = start_session(host, port, output, timeout, check)
    active, preview = root.findtext('active'), root.findtext('preview')
    (output / 'baseline.xml').write_bytes(baseline)
    scenarios = []
    manifest = dict(schemaVersion=1, mode='driveEvents', host=MANIFEST_HOST, port=port,
                    scenarios=scenarios, completed=False, restored=False)
    def snapshots(label):
        records = []
        begin = time.monotonic_ns()
        for delay in (0, .05, .2, 1.1):
            time.sleep(delay)
            body = connection.command('XML')
            name = f'{label}-{len(records)}.xml'
            (output / name).write_bytes(body)
            records.append(dict(file=name, elapsedNs=time.monotonic_ns()-begin))
        return records
    def restore():
        connection.command('FUNCTION OverlayInputAllOff')
        connection.command('FUNCTION CutDirect Input=' + active)
        time.sleep(.1)
        connection.command('FUNCTION PreviewInput Input=' + preview)
        time.sleep(.1)
        closing = connection.command('XML')
        if normalise_xml(baseline) != normalise_xml(closing):
            (output / 'restore-mismatch.xml').write_bytes(closing)
            raise ValueError('event capture restoration verification failed')
        return closing
    cases = [
        ('preview-events', ['FUNCTION PreviewInput Input=3']),
        ('cut-events', ['FUNCTION CutDirect Input=3']),
        ('pipeline-current-drop', ['FUNCTION CutDirect Input=3', 'FUNCTION CutDirect Input=' + active]),
        ('pipeline-last-wins', ['FUNCTION CutDirect Input=3', 'FUNCTION CutDirect Input=4']),
        ('overlay-in', ['FUNCTION OverlayInput1In Input=5']),
        ('overlay-toggle', ['FUNCTION OverlayInput1 Input=5', 'FUNCTION OverlayInput1 Input=5']),
        ('overlay-out', ['FUNCTION OverlayInput1In Input=5', 'FUNCTION OverlayInput1Out']),
        ('all-overlays-off', ['FUNCTION OverlayInput1In Input=5', 'FUNCTION OverlayInputAllOff']),
        ('unknown-command', ['NOTACOMMAND']),
        ('missing-xmltext', ['XMLTEXT vmix/noSuchEntry']),
        ('duplicate-subscribe', ['SUBSCRIBE TALLY', 'SUBSCRIBE ACTS', 'SUBSCRIBE TALLY', 'SUBSCRIBE ACTS']),
    ]
    try:
        connection.command('SUBSCRIBE TALLY')
        connection.command('SUBSCRIBE ACTS')
        for label, commands in cases:
            start = len(transcript)
            if label.startswith('pipeline'):
                data = ('\r\n'.join(commands) + '\r\n').encode()
                connection.record('sent', 'commands', data)
                connection.socket.settimeout(connection.timeout)
                connection.socket.sendall(data)
                replies = []
                while len(replies) < len(commands):
                    line = connection.line()
                    if line.startswith(b'FUNCTION '):
                        replies.append(line.decode().strip())
                    else:
                        transcript[-1]['kind'] = 'event'
            else:
                replies = [connection.command(command).decode().strip() for command in commands]
            records = snapshots(label)
            restore()
            scenarios.append(dict(name=label, commands=commands, replies=replies, snapshots=records,
                                  transcriptStart=start, transcriptEnd=len(transcript), restored=True))
        connection.command('UNSUBSCRIBE TALLY')
        connection.command('UNSUBSCRIBE TALLY')
        connection.command('UNSUBSCRIBE ACTS')
        connection.command('UNSUBSCRIBE ACTS')
        manifest['completed'] = True
    finally:
        finish(output, connection, transcript, manifest,
               lambda: (output / 'restored.xml').write_bytes(restore()))
    return manifest


def drive_catalog(host, port, output, timeout):
    def check(state):
        require_scratch(state)
        if any(item.get('type') == 'Blank' for item in state.find('inputs')):
            raise ValueError('catalog capture refuses Blank placeholders because AddInput replaces their identities')

    connection, transcript, baseline, root = start_session(host, port, output, timeout, check, buses=False)
    keys = {item.get('key') for item in root.find('inputs')}
    (output / 'baseline.xml').write_bytes(baseline)
    manifest = dict(schemaVersion=1, mode='driveCatalog', host=MANIFEST_HOST, port=port,
                    completed=False, restored=False)
    created = None
    def restore():
        if created:
            connection.command('FUNCTION RemoveInput Input=' + created)
            time.sleep(.2)
        closing = connection.command('XML')
        (output / 'restored.xml').write_bytes(closing)
        if normalise_xml(baseline) != normalise_xml(closing):
            raise ValueError('catalog capture restoration verification failed')
    try:
        connection.command('SUBSCRIBE TALLY')
        connection.command('SUBSCRIBE ACTS')
        connection.command('FUNCTION AddInput Value=Colour|%23FF0000')
        deadline = time.monotonic() + 3
        while created is None:
            body = connection.command('XML')
            added = [item for item in ET.fromstring(body).find('inputs') if item.get('key') not in keys]
            if len(added) > 1:
                raise ValueError('catalog changed concurrently; new input ownership ambiguous')
            if added:
                item = added[0]
                if item.get('type') != 'Colour':
                    raise ValueError('unexpected created input type')
                created = item.get('key')
                (output / 'added.xml').write_bytes(body)
            elif time.monotonic() >= deadline:
                raise ValueError('AddInput did not produce an identifiable new input')
            else:
                time.sleep(.05)
        manifest['createdKey'] = created
        connection.command('FUNCTION SetInputName Input=' + created + '&Value=Capture%20Colour')
        time.sleep(.1)
        (output / 'renamed.xml').write_bytes(connection.command('XML'))
        manifest['completed'] = True
    finally:
        finish(output, connection, transcript, manifest, restore)
    return manifest


def edge_queries(host, port, output, timeout):
    scenarios = []
    connection, transcript, baseline, root = start_session(
        host, port, output, timeout, lambda state: require_scratch(state, (2, 3, 8)))
    (output / 'baseline.xml').write_bytes(baseline)
    manifest = dict(schemaVersion=1, mode='edgeQueries', host=MANIFEST_HOST, port=port,
                    scenarios=scenarios, completed=False, restored=False)
    def save(label):
        xml = connection.command('XML')
        (output / (label + '.xml')).write_bytes(xml)
        return ET.fromstring(xml)
    def restore():
        connection.command('FUNCTION CutDirect Input=' + root.findtext('active'))
        time.sleep(.15)
        connection.command('FUNCTION PreviewInput Input=' + root.findtext('preview'))
        time.sleep(.15)
        body = connection.command('XML')
        if normalise_xml(body) != normalise_xml(baseline):
            (output / 'restore-mismatch.xml').write_bytes(body)
            raise ValueError('edge capture did not restore original state')
        return body
    try:
        queries = [('duplicate-subscriptions', ['SUBSCRIBE TALLY', 'SUBSCRIBE TALLY',
                    'SUBSCRIBE ACTS', 'SUBSCRIBE ACTS', 'UNSUBSCRIBE ACTS',
                    'UNSUBSCRIBE ACTS', 'UNSUBSCRIBE TALLY', 'UNSUBSCRIBE TALLY']),
                   ('input-title-plus', ['FUNCTION PreviewInput Input=NDI+Camera3+%28Chan+1%29']),
                   ('input-title-percent20', ['FUNCTION PreviewInput Input=NDI%20Camera3%20%28Chan%201%29']),
                   ('main-mix', ['FUNCTION PreviewInput Input=3&Mix=0']),
                   ('missing-mix', ['FUNCTION PreviewInput Input=3&Mix=99']),
                   ('same-input-both-buses', ['FUNCTION PreviewInput Input=' + root.findtext('active')]),
                   ('source-preview-virtual-program', ['FUNCTION CutDirect Input=8', 'FUNCTION PreviewInput Input=2']),
                   ('source-program-virtual-preview', ['FUNCTION CutDirect Input=2', 'FUNCTION PreviewInput Input=8'])]
        for label, commands in queries:
            replies = []
            start = len(transcript)
            for command in commands:
                replies.append(connection.command(command).decode().strip())
                time.sleep(.15)
            save(label)
            tally = connection.command('TALLY').decode().strip()
            restore()
            scenarios.append(dict(name=label, commands=commands, replies=replies, tally=tally,
                                  transcriptStart=start, transcriptEnd=len(transcript), restored=True))
        for identity, (label, payload) in enumerate([
            ('line-feed-only', b'VERSION\n'),
            ('no-line-ending', b'VERSION'),
            ('invalid-utf8', b'NOTACOMMAND \xff\r\n'),
            ('bounded-long-line', b'NOTACOMMAND ' + b'x'*2048 + b'\r\n'),
            ('quit', b'QUIT\r\n'),
        ], 2):
            peer = Connection(host, port, .4, transcript, identity)
            try:
                peer.record('sent', 'command', payload)
                peer.socket.settimeout(peer.timeout)
                peer.socket.sendall(payload)
                try:
                    reply = peer.readline(time.monotonic() + peer.timeout)
                    peer.record('received', 'reply' if reply else 'eof', reply)
                    outcome = 'reply' if reply else 'eof'
                except (TimeoutError, socket.timeout):
                    outcome = 'noReplyWithin400ms'
                scenarios.append(dict(name=label, connection=identity, outcome=outcome))
            finally:
                peer.close()
        manifest['completed'] = True
    finally:
        finish(output, connection, transcript, manifest,
               lambda: (output / 'restored.xml').write_bytes(restore()))
    return manifest


def drive_cut_interrupt(host, port, output, timeout):
    """Capture a cut overriding a pending named transition."""
    connection, transcript, baseline, root = start_session(
        host, port, output, timeout, lambda state: require_scratch(state, (3, 4)))
    (output / 'baseline.xml').write_bytes(baseline)
    active, preview = root.findtext('active'), root.findtext('preview')
    manifest = dict(schemaVersion=1, mode='driveCutInterrupt', host=MANIFEST_HOST,
                    port=port, completed=False, restored=False)
    def restore():
        connection.command('FUNCTION CutDirect Input=' + active)
        time.sleep(.2)
        connection.command('FUNCTION PreviewInput Input=' + preview)
        time.sleep(.2)
        closing = connection.command('XML')
        (output / 'restored.xml').write_bytes(closing)
        if normalise_xml(closing) != normalise_xml(baseline):
            raise ValueError('cut interrupt capture did not restore original state')
    try:
        connection.command('SUBSCRIBE TALLY')
        connection.command('SUBSCRIBE ACTS')
        connection.command('FUNCTION Fade Input=3&Duration=500')
        connection.command('FUNCTION CutDirect Input=4')
        for index in range(9):
            body = connection.command('XML')
            (output / f'state-{index}.xml').write_bytes(body)
            connection.command('TALLY')
            time.sleep(.1)
        manifest['completed'] = True
    finally:
        finish(output, connection, transcript, manifest, restore)
    return manifest


# Sample times, in seconds after the scenario's first command: a transition
# without Duration runs for a time no capture shows yet, so its samples are
# dense up to 3.5 s; an audio change applies at once.
GAP_TRANSITION_OFFSETS = (0, .1, .2, .3, .4, .5, .6, .7, .8, 1, 1.25, 1.5, 2, 2.5, 3, 3.5)
GAP_AUDIO_OFFSETS = (0, .1, .3, 1.1)
GAP_PTZ_OFFSETS = (0, .1, .3, 1.1, 3)


# SetVolumeFade on Input 1: (label, starting fader level or None for the
# baseline, target level, duration in ms). Each fade is watched for twice its
# duration plus FADE_SETTLE_SECONDS.
VOLUME_FADES = (
    ('down-50ms', None, 50, 50),
    ('down-100ms', None, 50, 100),
    ('down-200ms', None, 50, 200),
    ('down-200ms-repeat', None, 50, 200),
    ('down-300ms', None, 50, 300),
    ('down-500ms', None, 50, 500),
    ('down-1000ms', None, 50, 1000),
    ('down-2000ms', None, 50, 2000),
    ('up-200ms', 50, 100, 200),
    ('up-1000ms', 50, 100, 1000),
    ('to-zero-500ms', None, 0, 500),
    ('to-current-200ms', None, 100, 200),
)
FADE_POLL_SECONDS = .005
FADE_SETTLE_SECONDS = .3


def drive_volume_fades(host, port, output, timeout):
    """Capture SetVolumeFade on Input 1 across durations, directions and
    targets, with ACTS subscribed. TALLY is polled every FADE_POLL_SECONDS
    while a fade runs, so each push is read within a poll of being sent, and
    XML is read after every poll that brought a push."""
    def check(state):
        require_scratch(state, (1,))
        first = state.find("inputs/input[@number='1']")
        if first.get('volume') is None:
            raise ValueError('capture refused: Input 1 must carry audio')
        if round(fader_level(first.get('volume'))) != 100:
            raise ValueError('capture refused: Input 1 must be at fader level 100')
        require_integer_levels(audio_gains(state) + [bus.get('volume') for bus in audio_buses(state)
                                                     if bus.get('volume') is not None])

    connection, transcript, baseline, root = start_session(host, port, output, timeout, check)
    (output / 'baseline.xml').write_bytes(baseline)
    scenarios = []
    manifest = dict(schemaVersion=1, mode='driveVolumeFades', host=MANIFEST_HOST, port=port,
                    pollIntervalMs=FADE_POLL_SECONDS * 1000, scenarios=scenarios,
                    completed=False, restored=False)

    def restore():
        return restore_audio(connection, root, baseline, ET.fromstring(connection.command('XML')), output,
                             'volume fade capture')

    def volume(state):
        return state.find("inputs/input[@number='1']").get('volume')

    def fade(label, start, target, milliseconds):
        first = len(transcript)
        if start is not None:
            connection.command(f'FUNCTION SetVolume Input=1&Value={start}')
            await_document(connection, lambda state: round(fader_level(volume(state))) == start)
        snapshots = []

        def snapshot(begin_ns):
            name = f'{label}-{len(snapshots)}.xml'
            (output / name).write_bytes(connection.command('XML'))
            snapshots.append(dict(file=name, elapsedNs=time.monotonic_ns() - begin_ns))

        command = f'FUNCTION SetVolumeFade Input=1&Value={target}%2C{milliseconds}'
        start_row = len(transcript)
        begin, begin_ns = time.monotonic(), time.monotonic_ns()
        reply = connection.command(command).decode().strip()
        snapshot(begin_ns)
        end = begin + 2 * milliseconds / 1000 + FADE_SETTLE_SECONDS
        polls = 0
        while time.monotonic() < end:
            seen = len(transcript)
            connection.command('TALLY')
            polls += 1
            if any(row['kind'] == 'event' for row in transcript[seen:]):
                snapshot(begin_ns)
            time.sleep(max(0, begin + polls * FADE_POLL_SECONDS - time.monotonic()))
        snapshot(begin_ns)
        restore()
        scenarios.append(dict(name=label, startLevel=start, targetLevel=target, durationMs=milliseconds,
                              command=command, reply=reply, snapshots=snapshots, polls=polls,
                              transcriptStart=first, fadeStart=start_row, transcriptEnd=len(transcript),
                              restored=True))

    try:
        connection.command('SUBSCRIBE ACTS')
        for scenario in VOLUME_FADES:
            fade(*scenario)
        connection.command('UNSUBSCRIBE ACTS')
        manifest['completed'] = True
    finally:
        finish(output, connection, transcript, manifest,
               lambda: (output / 'restored.xml').write_bytes(restore()))
    return manifest


def drive_gaps(host, port, output, timeout, ptz_input=None, ptz_return=None):
    """Capture what the simulator lists as uncharacterised: named transitions
    without Duration or Input, Cut with an Input, and the audio functions with
    TALLY and ACTS subscribed. PTZMoveToVirtualInputPosition runs only when
    the operator names the PTZ virtual input to move, because it moves a
    camera and no XML records where the camera was. A named return input on
    the same camera moves it back afterwards, and that move is captured too."""
    def check(state):
        ptz = [number for number in (ptz_input, ptz_return) if number is not None]
        require_scratch(state, (1, 3, 4, *ptz))
        if {state.findtext('active'), state.findtext('preview')} & {'3', '4'}:
            raise ValueError('capture refused: Inputs 3 and 4 must be on neither Program nor Preview')
        first = state.find("inputs/input[@number='1']")
        if any(first.get(name) is None for name in ('volume', 'muted', 'solo', 'soloPFL', 'audiobusses')):
            raise ValueError('capture refused: Input 1 must carry audio')
        if state.find('audio/master') is None:
            raise ValueError('capture refused: the document has no master audio')
        for number in ptz:
            if state.find(f"inputs/input[@number='{number}']").get('type') != 'Virtual':
                raise ValueError(f'capture refused: Input {number} is not a virtual input')
        if ptz_return is not None:
            # vMix titles a PTZ virtual input after its camera's input.
            titles = {state.find(f"inputs/input[@number='{number}']").get('title') for number in ptz}
            if ptz_return == ptz_input or len(titles) != 1:
                raise ValueError(f'capture refused: Input {ptz_return} is not another position '
                                 f'of the camera Input {ptz_input} moves')
        require_integer_levels(audio_gains(state) + [bus.get('volume') for bus in audio_buses(state)
                                                     if bus.get('volume') is not None])

    connection, transcript, baseline, root = start_session(host, port, output, timeout, check)
    (output / 'baseline.xml').write_bytes(baseline)
    active, preview = root.findtext('active'), root.findtext('preview')
    scenarios, skipped = [], []
    manifest = dict(schemaVersion=1, mode='driveGaps', host=MANIFEST_HOST, port=port, ptzInput=ptz_input,
                    ptzReturnInput=ptz_return,
                    scenarios=scenarios, skipped=skipped, completed=False, restored=False)

    def restore():
        state = ET.fromstring(connection.command('XML'))
        if state.findtext('active') != active:
            connection.command('FUNCTION CutDirect Input=' + active)
            state = ET.fromstring(await_document(connection, lambda now: now.findtext('active') == active))
        if state.findtext('preview') != preview:
            connection.command('FUNCTION PreviewInput Input=' + preview)
            state = ET.fromstring(await_document(connection, lambda now: now.findtext('preview') == preview))
        return restore_audio(connection, root, baseline, state, output, 'gap capture')

    def sample(label, commands, offsets):
        start = len(transcript)
        begin, begin_ns = time.monotonic(), time.monotonic_ns()
        replies = [connection.command(command).decode().strip() for command in commands]
        snapshots = []
        for offset in offsets:
            delay = begin + offset - time.monotonic()
            if delay > 0:
                time.sleep(delay)
            body = connection.command('XML')
            name = f'{label}-{len(snapshots)}.xml'
            (output / name).write_bytes(body)
            snapshots.append(dict(file=name, elapsedNs=time.monotonic_ns() - begin_ns))
        restore()
        scenarios.append(dict(name=label, commands=commands, replies=replies, snapshots=snapshots,
                              transcriptStart=start, transcriptEnd=len(transcript), restored=True))

    def other_level(gain, wanted=50):
        """A fader level other than the baseline gain's, so the change shows."""
        return wanted if round(fader_level(gain)) != wanted else 75

    first = root.find("inputs/input[@number='1']")
    master = root.find('audio/master')
    transitions = [
        ('fade-without-duration', ['FUNCTION Fade Input=3']),
        ('merge-without-duration', ['FUNCTION Merge Input=3']),
        ('zoom-without-duration', ['FUNCTION Zoom Input=3']),
        ('fade-without-input', ['FUNCTION Fade Duration=500']),
        ('fade-without-input-or-duration', ['FUNCTION Fade']),
        ('cut-with-input', ['FUNCTION Cut Input=3']),
        ('cut-with-preview-input', ['FUNCTION Cut Input=' + preview]),
    ]
    on_a = 'A' in bus_letters(first.get('audiobusses'))
    audio = [
        ('volume', [f'FUNCTION SetVolume Input=1&Value={other_level(first.get("volume"))}']),
        ('volume-fade', [f'FUNCTION SetVolumeFade Input=1&Value={other_level(first.get("volume"))}%2C200']),
        ('audio-on' if first.get('muted') == 'True' else 'audio-off',
         ['FUNCTION ' + ('AudioOn' if first.get('muted') == 'True' else 'AudioOff') + ' Input=1']),
        ('audio-toggle', ['FUNCTION Audio Input=1']),
        ('solo-off' if first.get('solo') == 'True' else 'solo-on',
         ['FUNCTION ' + ('SoloOff' if first.get('solo') == 'True' else 'SoloOn') + ' Input=1']),
        ('solo-toggle', ['FUNCTION Solo Input=1']),
        ('solo-all-off', ['FUNCTION SoloOn Input=1', 'FUNCTION SoloAllOff']),
        ('solo-pfl', ['FUNCTION SoloPFL Input=1']),
        ('input-bus-off' if on_a else 'input-bus-on',
         ['FUNCTION ' + ('AudioBusOff' if on_a else 'AudioBusOn') + ' Input=1&Value=A']),
        ('input-bus-toggle', ['FUNCTION AudioBus Input=1&Value=A']),
        ('master-volume', [f'FUNCTION SetMasterVolume Value={other_level(master.get("volume"))}']),
        ('headphones-volume', [f'FUNCTION SetHeadphonesVolume Value={other_level(master.get("headphonesVolume"))}']),
        ('master-audio-on' if master.get('muted') == 'True' else 'master-audio-off',
         ['FUNCTION ' + ('MasterAudioOn' if master.get('muted') == 'True' else 'MasterAudioOff')]),
        ('master-audio-toggle', ['FUNCTION MasterAudio']),
    ]
    bus_a = root.find('audio/busA')
    if bus_a is None:
        skipped.append(dict(names=['bus-volume', 'bus-audio-off', 'bus-audio-on', 'bus-audio-toggle'],
                            reason='the baseline has no <busA>'))
    else:
        audio += [
            ('bus-volume', [f'FUNCTION SetBusAVolume Value={other_level(bus_a.get("volume"))}']),
            ('bus-audio-on' if bus_a.get('muted') == 'True' else 'bus-audio-off',
             ['FUNCTION ' + ('BusXAudioOn' if bus_a.get('muted') == 'True' else 'BusXAudioOff') + ' Value=A']),
            ('bus-audio-toggle', ['FUNCTION BusXAudio Value=A']),
        ]
    try:
        connection.command('SUBSCRIBE TALLY')
        connection.command('SUBSCRIBE ACTS')
        for label, commands in transitions:
            sample(label, commands, GAP_TRANSITION_OFFSETS)
        for label, commands in audio:
            sample(label, commands, GAP_AUDIO_OFFSETS)
        if ptz_input is None:
            skipped.append(dict(names=['ptz-move-to-virtual-input'], reason='no PTZ virtual input was named'))
        else:
            try:
                sample('ptz-move-to-virtual-input', [f'FUNCTION PTZMoveToVirtualInputPosition Input={ptz_input}'],
                       GAP_PTZ_OFFSETS)
            finally:
                if ptz_return is not None:
                    sample('ptz-return-to-virtual-input',
                           [f'FUNCTION PTZMoveToVirtualInputPosition Input={ptz_return}'], GAP_PTZ_OFFSETS)
        connection.command('UNSUBSCRIBE TALLY')
        connection.command('UNSUBSCRIBE ACTS')
        manifest['completed'] = True
    finally:
        finish(output, connection, transcript, manifest,
               lambda: (output / 'restored.xml').write_bytes(restore()))
    return manifest


# The quiet window, in seconds, read on the subscribed connection after each
# fenced exchange and before each case: a line that follows a fence is kept
# with its exchange, and none is left over for the next.
FENCE_SETTLE_SECONDS = .5


def fenced_kind(line):
    """The transcript kind of a line read on the fenced-query capture's
    subscribed connection. Every TALLY OK and ACTS OK line is an event: on a
    connection subscribed to both topics a query's own answer cannot be told
    apart from a push. Every other line is a reply."""
    return 'event' if line.startswith((b'TALLY OK', b'ACTS OK')) else 'reply'


def line_text(line):
    return line.decode('utf-8', 'replace').rstrip('\r\n')


def answers_query(query, line):
    """Whether line may answer query, a TALLY or an ACTS command: it has the
    shape of its reply, naming the activator asked for (ignoring case), or it
    refuses it."""
    keyword, _, name = query.partition(' ')
    text = line_text(line)
    if text == 'ER' or text.startswith(('ER ', keyword + ' ER')):
        return True
    if text != keyword + ' OK' and not text.startswith(keyword + ' OK '):
        return False
    return not name or text[len(keyword) + 4:].split(' ', 1)[0].lower() == name.lower()


def read_through_fence(connection, deadline):
    """Read an exchange through the reply to its VERSION fence, recording each
    line with its fenced_kind, and return the lines."""
    lines = []
    while True:
        line = connection.line(deadline=deadline)
        connection.transcript[-1]['kind'] = fenced_kind(line)
        lines.append(line)
        if line.startswith(b'VERSION '):
            return lines
        if not line.startswith((b'TALLY ', b'ACTS ', b'FUNCTION ', b'ER')):
            raise ValueError(f'unexpected line in a fenced exchange: {line!r}')


def read_quiet(connection, seconds):
    """Read whatever arrives within seconds, recording each line with its
    fenced_kind, and return the lines."""
    deadline = time.monotonic() + seconds
    lines = []
    while True:
        try:
            line = connection.line(deadline=deadline)
        except TimeoutError:
            return lines
        connection.transcript[-1]['kind'] = fenced_kind(line)
        lines.append(line)


def drive_fenced_queries(host, port, output, timeout):
    """Capture TALLY and ACTS queries fenced by VERSION on a connection
    subscribed to TALLY and ACTS: unraced; raced by a CutDirect pipelined
    ahead of them in the same write; raced by a CutDirect written just before
    them on a second connection; and refused. The query and its fence go out
    in one write, and the exchange is read through the fence's reply and a
    quiet window after it. A cut case cuts to Inputs 4 then 5, or 5 then 4,
    one exchange each, and every case is restored and verified before the
    next."""
    def check(state):
        require_scratch(state, (4, 5))
        for number in ('4', '5'):
            for bus, current in (('Program', state.findtext('active')), ('Preview', state.findtext('preview'))):
                if current == number:
                    raise ValueError('capture refused: Inputs 4 and 5 must be on neither Program nor Preview; '
                                     f'Input {number} is on {bus}')
        shown = [overlay.get('number') or '?' for overlay in state.findall('overlays/overlay') if overlay.text]
        if shown:
            raise ValueError('capture refused: the overlays must be empty; overlay ' + ', '.join(shown)
                             + ' shows an input')

    connection, transcript, baseline, root = start_session(host, port, output, timeout, check)
    (output / 'baseline.xml').write_bytes(baseline)
    active, preview = root.findtext('active'), root.findtext('preview')
    scenarios = []
    manifest = dict(schemaVersion=1, mode='driveFencedQueries', host=MANIFEST_HOST, port=port,
                    subscriptions=['TALLY', 'ACTS'], fence='VERSION', settleMs=FENCE_SETTLE_SECONDS * 1000,
                    scenarios=scenarios, completed=False, restored=False)
    second = None

    def restore():
        state = ET.fromstring(connection.command('XML'))
        if state.findtext('active') != active:
            connection.command('FUNCTION CutDirect Input=' + active)
            state = ET.fromstring(await_document(connection, lambda now: now.findtext('active') == active))
        if state.findtext('preview') != preview:
            connection.command('FUNCTION PreviewInput Input=' + preview)
            state = ET.fromstring(await_document(connection, lambda now: now.findtext('preview') == preview))
        return restore_audio(connection, root, baseline, state, output, 'fenced query capture')

    def lines(read):
        return [dict(kind=fenced_kind(line), line=line_text(line)) for line in read]

    def exchange(query, cut, racing):
        """Write query and its fence in one write on the subscribed connection:
        after a CutDirect to cut in the same write, or, when racing, after the
        CutDirect has been written on the second connection."""
        commands, race = [query, 'VERSION'], None
        if cut is not None:
            if racing:
                race = f'FUNCTION CutDirect Input={cut}'
            else:
                commands.insert(0, f'FUNCTION CutDirect Input={cut}')
        start = len(transcript)
        deadline = time.monotonic() + connection.timeout
        if race is not None:
            data = (race + '\r\n').encode()
            second.record('sent', 'command', data)
            second.socket.settimeout(second.timeout)
            second.socket.sendall(data)
        data = ('\r\n'.join(commands) + '\r\n').encode()
        connection.record('sent', 'commands', data)
        connection.socket.settimeout(connection.timeout)
        connection.socket.sendall(data)
        read = read_through_fence(connection, deadline)
        fence = len(transcript)
        record = dict(connection=1, commands=commands, race=None)
        if race is not None:
            # The second connection is not subscribed: its next line is the reply.
            reply = second.line()
            if not reply.startswith(b'FUNCTION '):
                raise ValueError(f'unexpected reply to the racing cut: {reply!r}')
            record['race'] = dict(connection=2, command=race, reply=line_text(reply))
        after = read_quiet(connection, FENCE_SETTLE_SECONDS)
        answers = [line_text(line) for line in read if answers_query(query, line)]
        record.update(lines=lines(read), answers=answers, answer=answers[-1] if answers else None,
                      afterFence=lines(after), transcriptStart=start, fenceEnd=fence,
                      transcriptEnd=len(transcript))
        return record

    def case(name, label, query, cuts=(None,), racing=False):
        start = len(transcript)
        before = read_quiet(connection, FENCE_SETTLE_SECONDS)
        exchanges = [exchange(query, cut, racing) for cut in cuts]
        restore()
        scenarios.append(dict(name=name, case=label, query=query, cuts=[cut for cut in cuts if cut is not None],
                              race='secondConnection' if racing else 'pipelined' if cuts != (None,) else None,
                              beforeCase=lines(before), exchanges=exchanges, transcriptStart=start,
                              transcriptEnd=len(transcript), restored=True))

    cases = [('tally-unraced', 'a', 'TALLY'), ('activator-unraced', 'b', 'ACTS Input')]
    for label, query, racing, kind in (('c', 'TALLY', False, 'tally-pipelined'),
                                       ('d', 'ACTS Input', False, 'activator-pipelined'),
                                       ('e', 'TALLY', True, 'tally-second-connection'),
                                       ('f', 'ACTS Input', True, 'activator-second-connection')):
        for cuts in ((4, 5), (5, 4)):
            cases.append((f'{kind}-cut-{cuts[0]}-then-{cuts[1]}', label, query, cuts, racing))
    cases.append(('overlay-refused', 'g', 'ACTS Overlay1'))
    try:
        try:
            connection.command('SUBSCRIBE TALLY')
            connection.command('SUBSCRIBE ACTS')
            second = Connection(host, port, timeout, transcript, 2, connection.origin)
            for scenario in cases:
                case(*scenario)
            connection.command('UNSUBSCRIBE TALLY')
            connection.command('UNSUBSCRIBE ACTS')
            manifest['completed'] = True
        finally:
            if second is not None:
                second.close()
    finally:
        finish(output, connection, transcript, manifest,
               lambda: (output / 'restored.xml').write_bytes(restore()))
    return manifest


# The functions that change what an output shows, in the order vMix lists them.
OUTPUT_FUNCTIONS = ('SetOutput2', 'SetOutput3', 'SetOutput4', 'SetOutputExternal2',
                    'SetOutputFullscreen', 'SetOutputFullscreen2')
# Seconds after a SetOutput reply at which the output source capture reads XML.
OUTPUT_SAMPLE_OFFSETS = (0, .025, .1, .25, .65, 1.15)
OUTPUT_QUIET_SECONDS = .25
OUTPUT_RESTORE_SECONDS = 4


def wire_token(text):
    """A parameter value as the crate's function encoding writes it: every
    byte but an ASCII letter or digit is percent-escaped."""
    return ''.join(chr(byte) if byte < 128 and chr(byte).isalnum() else f'%{byte:02X}'
                   for byte in text.encode('utf-8'))


def output_rows(state):
    """The <output> rows of a document by type and number, each as its attributes."""
    return {(row.get('type'), row.get('number')): dict(row.attrib) for row in state.findall('outputs/output')}


def output_changes(before, after):
    """The outputs whose rows differ between two output_rows, in document order."""
    return [dict(type=output_type, number=number, was=before.get((output_type, number)),
                 now=after.get((output_type, number)))
            for output_type, number in dict.fromkeys([*before, *after])
            if before.get((output_type, number)) != after.get((output_type, number))]


def outside_outputs(body):
    """A document without its <outputs> and its meters, for comparison."""
    root = ET.fromstring(body)
    for element in root.findall('outputs'):
        root.remove(element)
    return normalise_xml(ET.tostring(root))


def routed_input(state):
    """The input the output source capture routes: the first listed one that
    is not a virtual input, is on neither Program nor Preview, has a letter
    in its key and in its title, so that each can be sent in the other case,
    and whose title no input listed before it has as its key, title or short
    title in either case, so that the title can select no input but this
    one. Virtual inputs are never named: selecting one can move a camera, and
    no capture shows what an output does with one."""
    buses = (state.findtext('active'), state.findtext('preview'))
    earlier = set()
    for item in state.findall('inputs/input'):
        key, title = item.get('key') or '', item.get('title') or ''
        if (item.get('type') != 'Virtual' and item.get('number') not in buses and key.swapcase() != key
                and title.swapcase() != title and title.lower() not in earlier):
            return item
        earlier.update(name.lower() for name in (key, title, item.get('shortTitle') or ''))
    return None


def drive_output_sources(host, port, output, timeout):
    """Capture what the SetOutput functions do to <outputs>, on a connection
    subscribed to TALLY and ACTS: each function showing Preview and then one
    input; SetOutput2 showing every other documented source, the input by its
    key and by its title, each as written and in the other case, and a run of
    sources with nothing restored between them; and SetOutput2 given an
    unlisted input, a Value in the other case, an unknown Value while showing
    Output and while showing MultiView, an empty Value and none. XML is read
    at OUTPUT_SAMPLE_OFFSETS after each reply, and every case is restored and
    verified before the next."""
    def check(state):
        require_scratch(state)
        rows = state.findall('outputs/output')
        strays = [f'{row.get("type")} {row.get("number")} shows {row.get("source")}' for row in rows
                  if row.get('source') != 'Output']
        if not rows or strays or len(output_rows(state)) != len(rows):
            raise ValueError('capture refused: the document must list its outputs, each once and showing Output, '
                             'which is what the capture restores; '
                             + (', '.join(strays) or ('it lists none' if not rows else 'it lists one twice')))
        if not all((item.get('number') or '').isascii() and (item.get('number') or '').isdigit()
                   for item in state.findall('inputs/input')):
            raise ValueError('capture refused: every input must carry its number')
        if routed_input(state) is None:
            raise ValueError('capture refused: the scratch preset needs an input that is not a virtual input, '
                             'is on neither Program nor Preview, has a letter in its key and in its title, and '
                             'whose title no input listed before it shares')

    connection, transcript, baseline, root = start_session(host, port, output, timeout, check)
    (output / 'baseline.xml').write_bytes(baseline)
    routed = routed_input(root)
    number, key, title = routed.get('number'), routed.get('key'), routed.get('title')
    unlisted = max(int(item.get('number')) for item in root.findall('inputs/input')) + 1
    before = output_rows(root)
    scenarios = []
    manifest = dict(schemaVersion=1, mode='driveOutputSources', host=MANIFEST_HOST, port=port,
                    subscriptions=['TALLY', 'ACTS'], input=dict(number=int(number), key=key, title=title),
                    sampleOffsetsMs=[round(offset * 1000) for offset in OUTPUT_SAMPLE_OFFSETS],
                    baselineOutputs=list(before.values()), scenarios=scenarios, completed=False, restored=False)

    def restore(link, functions=OUTPUT_FUNCTIONS):
        """Unless the document already equals the baseline, meters aside, set
        each of functions to Output on link and poll until it does. Return
        the document with the commands sent and their replies."""
        body, sent = link.command('XML'), []
        if normalise_xml(body) == normalise_xml(baseline):
            return body, sent
        for name in functions:
            command = f'FUNCTION {name} Value=Output'
            sent.append(dict(command=command, reply=line_text(link.command(command))))
        deadline = time.monotonic() + OUTPUT_RESTORE_SECONDS
        while True:
            body = link.command('XML')
            if normalise_xml(body) == normalise_xml(baseline):
                return body, sent
            if time.monotonic() >= deadline:
                (output / 'restore-mismatch.xml').write_bytes(body)
                raise ValueError('output source capture did not restore the starting XML; '
                                 'inspect restore-mismatch.xml')
            time.sleep(.05)

    def recover():
        """Restore every output on the capture's connection or, when that
        fails, on a new one, so that a lost reply or a closed connection
        does not leave an output changed."""
        try:
            return restore(connection)[0]
        except (OSError, ValueError, ET.ParseError):
            second = Connection(host, port, timeout, transcript, 2, connection.origin)
            try:
                return restore(second)[0]
            finally:
                second.close()

    def step(command):
        """Send one function and read XML at OUTPUT_SAMPLE_OFFSETS after its reply."""
        reply = connection.command('FUNCTION ' + command)
        replied = time.monotonic_ns()
        samples, seen = [], []
        for offset in OUTPUT_SAMPLE_OFFSETS:
            remaining = offset - (time.monotonic_ns() - replied) / 1_000_000_000
            if remaining > 0:
                time.sleep(remaining)
            body = connection.command('XML')
            samples.append(dict(elapsedNs=time.monotonic_ns() - replied, transcriptRow=len(transcript) - 1))
            seen.append(output_rows(ET.fromstring(body)))
        return dict(command='FUNCTION ' + command, reply=line_text(reply), samples=samples,
                    changes=output_changes(before, seen[-1]), settledBySample=seen.index(seen[-1]),
                    outsideOutputs=outside_outputs(body) != outside_outputs(baseline))

    def case(name, *commands):
        start = len(transcript)
        steps = [step(command) for command in commands]
        restoring = len(transcript)
        sent = restore(connection, dict.fromkeys(command.partition(' ')[0] for command in commands))[1]
        connection.observe(time.monotonic() + OUTPUT_QUIET_SECONDS)
        events = [line_text(base64.b64decode(row['base64'])) for row in transcript[start:] if row['kind'] == 'event']
        scenarios.append(dict(name=name, steps=steps, restoredBy=sent, events=events, transcriptStart=start,
                              restoreStart=restoring, transcriptEnd=len(transcript), restored=True))

    slots = ('output2', 'output3', 'output4', 'external2', 'fullscreen', 'fullscreen2')
    shown = f'Value=Input&Input={number}'
    cases = [(f'{slot}-preview', f'{name} Value=Preview') for slot, name in zip(slots, OUTPUT_FUNCTIONS)]
    cases += [(f'{slot}-input', f'{name} {shown}') for slot, name in zip(slots, OUTPUT_FUNCTIONS)]
    cases += [
        ('output2-multiview', 'SetOutput2 Value=MultiView'),
        ('output2-replay', 'SetOutput2 Value=Replay'),
        ('output2-mix-0', 'SetOutput2 Value=Mix&Mix=0'),
        ('output2-mix-1', 'SetOutput2 Value=Mix&Mix=1'),
        ('output2-mix-2', 'SetOutput2 Value=Mix&Mix=2'),
        ('output2-output', 'SetOutput2 Value=Output'),
        ('output2-input-key', 'SetOutput2 Value=Input&Input=' + wire_token(key)),
        ('output2-input-key-other-case', 'SetOutput2 Value=Input&Input=' + wire_token(key.swapcase())),
        ('output2-input-title', 'SetOutput2 Value=Input&Input=' + wire_token(title)),
        ('output2-input-title-other-case', 'SetOutput2 Value=Input&Input=' + wire_token(title.swapcase())),
        ('output2-sequence', 'SetOutput2 Value=Preview', 'SetOutput2 ' + shown, 'SetOutput2 Value=MultiView',
         'SetOutput2 Value=Mix&Mix=1', 'SetOutput2 Value=Replay', 'SetOutput2 ' + shown, 'SetOutput2 Value=Output'),
        ('output2-input-unlisted', f'SetOutput2 Value=Input&Input={unlisted}'),
        ('output2-value-other-case', 'SetOutput2 Value=multiview'),
        ('output2-value-unknown', 'SetOutput2 Value=CaptureProbe'),
        ('output2-value-unknown-after-multiview', 'SetOutput2 Value=MultiView', 'SetOutput2 Value=CaptureProbe'),
        ('output2-value-empty', 'SetOutput2 Value='),
        ('output2-value-missing', 'SetOutput2'),
    ]
    try:
        connection.command('SUBSCRIBE TALLY')
        connection.command('SUBSCRIBE ACTS')
        connection.observe(time.monotonic() + OUTPUT_QUIET_SECONDS)
        for scenario in cases:
            case(*scenario)
        connection.command('UNSUBSCRIBE TALLY')
        connection.command('UNSUBSCRIBE ACTS')
        manifest['completed'] = True
    finally:
        finish(output, connection, transcript, manifest,
               lambda: (output / 'restored.xml').write_bytes(recover()))
    return manifest


class PtzHelper:
    """Read and move the scratch camera of the PTZ contract through an
    operator-supplied command, so the capture tool needs no camera protocol.

    `COMMAND pose` must print one JSON object with numeric `pan` and `tilt` in
    degrees and `zoom` from 0 to 1. `COMMAND move PAN TILT ZOOM` must stop any
    motion, move the camera to that absolute pose and exit once the move is
    complete. A non-zero exit fails the step with the command's standard error.
    """

    TOLERANCE = dict(pan=.25, tilt=.25, zoom=.005)
    MOVE_TIMEOUT = 35

    def __init__(self, command, timeout):
        self.command = list(command)
        self.timeout = timeout

    def run(self, arguments, timeout):
        try:
            result = subprocess.run([*self.command, *arguments], stdin=subprocess.DEVNULL,
                                    capture_output=True, timeout=timeout, check=False)
        except subprocess.TimeoutExpired:
            raise ValueError(f'PTZ helper {arguments[0]} did not finish within {timeout:g} s') from None
        except OSError as error:
            raise ValueError(f'PTZ helper could not run: {error}') from error
        if result.returncode != 0:
            detail = result.stderr.decode('utf-8', 'replace').strip()[-500:]
            raise ValueError(f'PTZ helper {arguments[0]} exited with status {result.returncode}: {detail}')
        return result.stdout

    def pose(self):
        output = self.run(['pose'], self.timeout)
        try:
            reading = json.loads(output)
        except ValueError:
            raise ValueError('PTZ helper pose did not print a JSON object') from None
        pose = {axis: reading.get(axis) for axis in ('pan', 'tilt', 'zoom')} if isinstance(reading, dict) else {}
        if (len(pose) != 3
                or not all(type(value) in (float, int) and math.isfinite(value) for value in pose.values())
                or not -180 <= pose['pan'] <= 180 or not -90 <= pose['tilt'] <= 90 or not 0 <= pose['zoom'] <= 1):
            raise ValueError(f'PTZ helper pose is not pan -180..180, tilt -90..90 and zoom 0..1: {output[:200]!r}')
        return {axis: float(value) for axis, value in pose.items()}

    @classmethod
    def near(cls, pose, baseline):
        return all(abs(pose[axis] - baseline[axis]) <= tolerance for axis, tolerance in cls.TOLERANCE.items())

    def return_to(self, baseline):
        """Move back to the baseline pose. Return the errors; empty on success."""
        try:
            self.run(['move', *(repr(float(baseline[axis])) for axis in ('pan', 'tilt', 'zoom'))],
                     self.MOVE_TIMEOUT)
        except ValueError as error:
            return [f'move: {error}']
        return []


def contracts_configuration(config):
    """Require exact scratch fixture identities before opening a socket."""
    allowed = {'schemaVersion', 'expectedPreset', 'expectedVersion', 'inputs', 'retainedInputs', 'scenarios'}
    if not isinstance(config, dict) or config.get('schemaVersion') != 1 or set(config) - allowed:
        raise ValueError('contract capture requires a schemaVersion 1 fixture configuration')
    preset = config.get('expectedPreset')
    if (not isinstance(preset, str) or not ntpath.isabs(preset)
            or not ntpath.basename(preset).startswith(DISPOSABLE_PREFIX)
            or not preset.lower().endswith('.vmix')):
        raise ValueError(f'contract capture requires the absolute path of a saved {DISPOSABLE_PREFIX}*.vmix '
                         'scratch preset')
    scenarios = config.get('scenarios')
    if (not isinstance(scenarios, list) or not scenarios
            or any(name not in ('switching', 'audio', 'ptz') for name in scenarios)
            or len(set(scenarios)) != len(scenarios)):
        raise ValueError('scenarios must name distinct switching, audio or ptz groups')
    roles = {'program', 'preview', 'target'}
    if 'audio' in scenarios:
        roles.add('audio')
    if 'ptz' in scenarios:
        roles.update(('ptzSource', 'ptzTarget'))
    bindings = config.get('inputs')
    if not isinstance(bindings, dict) or set(bindings) != roles:
        raise ValueError(f'inputs must bind exactly these fixture roles: {", ".join(sorted(roles))}')
    retained = config.get('retainedInputs', [])
    if not isinstance(retained, list):
        raise ValueError('retainedInputs must be an array of exact input identities')
    identities = list(bindings.items())
    identities.extend((f'retainedInputs[{index}]', binding) for index, binding in enumerate(retained))
    seen = set()
    for label, binding in identities:
        if (not isinstance(binding, dict) or set(binding) != {'key', 'type', 'title'}
                or not all(isinstance(text, str) and text for text in binding.values())
                or str(uuid.UUID(binding['key'])) != binding['key'].lower()):
            raise ValueError(f'input {label} requires a canonical GUID, type and title')
        key = binding['key'].lower()
        if key in seen:
            raise ValueError(f'fixture input GUIDs must be distinct; repeated at {label}')
        seen.add(key)


def contracts_inventory(config, state):
    """Match the switcher's catalog to the configured roles and retained inputs."""
    if (state.findtext('preset') != config['expectedPreset']
            or state.findtext('version') != config.get('expectedVersion', '29.0.0.47')
            or any(state.findtext(name) != 'False' for name in ('recording', 'streaming', 'fadeToBlack'))
            or any(item.text for item in state.findall('overlays/overlay'))):
        raise ValueError('scratch preset/version, inactive outputs or empty overlays do not match')
    bindings = config['inputs']
    retained = config.get('retainedInputs', [])
    items = state.findall('inputs/input')
    numbers = [item.get('number', '') for item in items]
    by_key = {item.get('key'): item for item in items}
    if (len(items) != len(bindings) + len(retained) or len(by_key) != len(items) or len(set(numbers)) != len(items)
            or any(not number.isascii() or not number.isdecimal() or int(number) < 1 for number in numbers)):
        raise ValueError('scratch input catalog must contain exactly the configured roles and retained inputs '
                         'with distinct keys and numbers')

    def bound_input(label, binding):
        item = by_key.get(binding['key'])
        if item is None or any(item.get(field) != binding[field] for field in ('type', 'title')):
            raise ValueError(f'scratch catalog binding mismatch for {label}')
        return item

    roles = {role: bound_input(role, binding) for role, binding in bindings.items()}
    for index, binding in enumerate(retained):
        bound_input(f'retainedInputs[{index}]', binding)
    for role in ('program', 'preview', 'target'):
        if roles[role].get('type') != 'Colour' or roles[role].find('overlay') is not None:
            raise ValueError(f'{role} must be an unlayered scratch Colour input')
    if 'ptzTarget' in roles and (roles['ptzTarget'].get('type') != 'Virtual'
                                or roles['ptzSource'].get('type') not in ('NDI', 'Camera')):
        raise ValueError('PTZ requires a scratch Virtual input and its explicit NDI or Camera source')
    if 'audio' in roles and (roles['audio'].get('type') not in ('AudioFile', 'Video')
                             or roles['audio'].get('state') != 'Paused'):
        raise ValueError('audio must be a paused synthetic AudioFile or Video input')
    return roles


def capture_level(gain):
    """The whole fader level of a reported gain, which integer controls can restore."""
    gain = float(gain or 'nan')
    if not 0 <= gain <= 100:
        raise ValueError('fixture audio gain must be within 0..100')
    level = 100 * (gain / 100) ** .25
    if abs(level - round(level)) > .001:
        raise ValueError('fixture audio level cannot be restored through integer controls')
    return round(level)


def wire_guid(item):
    # Only canonical validated GUIDs reach here, so the hyphens are all that
    # the crate's function encoding escapes, and the catalog's hex spelling
    # is kept.
    return wire_token(item.get('key'))


def contract_audio_cases(audio, master):
    if master is None or audio.get('muted') not in ('True', 'False'):
        raise ValueError('scratch audio XML must report the source mute and master faders')
    number = audio.get('number')

    def changed(xpath, attribute, old):
        def reports_change(state):
            element = state.find(xpath)
            return element is not None and element.get(attribute) not in (None, old)
        return reports_change

    path = f"inputs/input[@number='{number}']"
    level = capture_level(audio.get('volume'))
    target = 50 if level != 50 else 75
    level_restore = f'SetVolume Input={number}&Value={level}'
    mute, unmute = f'AudioOff Input={number}', f'AudioOn Input={number}'
    if audio.get('muted') == 'True':
        mute, unmute = unmute, mute
    cases = [
        ('audio-input-level', f'SetVolume Input={number}&Value={target}', 'audio', level_restore,
         changed(path, 'volume', audio.get('volume'))),
        ('audio-input-fade', f'SetVolumeFade Input={number}&Value={target}%2C200', 'audio', level_restore,
         changed(path, 'volume', audio.get('volume'))),
        ('audio-input-mute', mute, 'audio', unmute, changed(path, 'muted', audio.get('muted'))),
    ]
    for attribute, command, label in (('volume', 'SetMasterVolume', 'audio-master-level'),
                                      ('headphonesVolume', 'SetHeadphonesVolume', 'audio-headphones-level')):
        old = master.get(attribute)
        level = capture_level(old)
        target = 50 if level != 50 else 75
        cases.append((label, f'{command} Value={target}', 'audio', f'{command} Value={level}',
                      changed('audio/master', attribute, old)))
    return cases


def drive_contracts(host, port, output, timeout, config_path, ptz_command=None):
    """Capture the contract cases a fixture configuration selects: named
    transitions and Cut addressed to an input, subscribed audio changes, and a
    virtual PTZ recall checked against independent camera readings. Each case
    runs between XML snapshots and is restored and verified before the next."""
    if not 0 < timeout <= 10:
        raise ValueError('contract capture timeout must be positive and at most ten seconds')
    raw_config = config_path.read_bytes()
    config = json.loads(raw_config)
    contracts_configuration(config)
    if ('ptz' in config['scenarios']) != (ptz_command is not None):
        raise ValueError('the ptz scenario group and --ptz-helper require each other')
    ptz = PtzHelper(ptz_command, timeout) if ptz_command is not None else None
    roles = {}

    def check(state):
        require_scratch(state)
        roles.update(contracts_inventory(config, state))
        if ((state.findtext('active'), state.findtext('preview'))
                != (roles['program'].get('number'), roles['preview'].get('number'))):
            raise ValueError('scratch Program and Preview must start on the configured Colour inputs')

    connection, transcript, baseline, initial = start_session(host, port, output, timeout, check)
    origin = connection.origin
    (output / 'baseline.xml').write_bytes(baseline)
    numbers = {role: item.get('number') for role, item in roles.items()}
    active, preview, target = (numbers[role] for role in ('program', 'preview', 'target'))
    normalized = normalise_xml(baseline)
    manifest = dict(schemaVersion=1, mode='driveContracts', host=MANIFEST_HOST, port=port,
                    capturedAt=datetime.datetime.now(datetime.timezone.utc).isoformat(),
                    configDigest=hashlib.sha256(raw_config).hexdigest(), configuration=config,
                    subscriptions={}, scenarios=[], completed=False, restored=False)
    pending = None
    baseline_pose = None

    def stamp():
        return time.monotonic_ns() - origin

    def read():
        body = connection.command('XML')
        return body, ET.fromstring(body)

    def snapshot(name):
        body, state = read()
        (output / name).write_bytes(body)
        return state

    def window(start, started_at):
        counts = dict(TALLY=0, ACTS=0)
        for item in transcript[start:]:
            if item['kind'] == 'event':
                prefix = base64.b64decode(item['base64']).split(b' ', 1)[0].decode('ascii')
                if prefix in counts:
                    counts[prefix] += 1
        return dict(transcriptStart=start, transcriptEnd=len(transcript), elapsedNsStart=started_at,
                    elapsedNsEnd=stamp(), notifications=counts)

    def require_ok(command):
        reply = connection.command('FUNCTION ' + command)
        if not reply.startswith(b'FUNCTION OK '):
            raise ValueError(f'restoration rejected {command}: {reply!r}')

    def wait_for(predicate, seconds=4):
        deadline = time.monotonic() + seconds
        while True:
            body, state = read()
            if predicate(body, state):
                return body
            if time.monotonic() >= deadline:
                (output / 'restore-mismatch.xml').write_bytes(body)
                raise ValueError('contract capture did not restore the scratch baseline')
            connection.observe(min(deadline, time.monotonic() + .05))

    def pose_sample():
        return dict(elapsedNs=stamp(), pose=ptz.pose())

    def restore(case, recovering=False):
        nonlocal connection
        start, started_at = len(transcript), stamp()
        label, _, scope, inverse, _ = case
        record = pending['recovery' if recovering else 'restoration'] = dict(verified=False)
        try:
            if recovering:
                connection.close()
                connection = None
            if scope == 'ptz':
                record['returnErrors'] = ptz.return_to(baseline_pose)
                if record['returnErrors'] and recovering:
                    record['retryReturnErrors'] = ptz.return_to(baseline_pose)
                samples = record['poseSamples'] = []
                deadline = time.monotonic() + 5
                stable_since = None
                while time.monotonic() < deadline:
                    samples.append(pose_sample())
                    if ptz.near(samples[-1]['pose'], baseline_pose):
                        now = time.monotonic()
                        stable_since = now if stable_since is None else stable_since
                        if now - stable_since >= 1.15:
                            break
                    else:
                        stable_since = None
                    time.sleep(.15)
                else:
                    raise ValueError('camera did not return to the independently read baseline pose')
                if record.get('retryReturnErrors', record['returnErrors']):
                    raise ValueError('camera return command reported an error')
            if recovering:
                connection = Connection(host, port, timeout, transcript, 2, origin)
            _, current = read()
            current_roles = contracts_inventory(config, current)
            if any(current_roles[role].get('number') != number for role, number in numbers.items()):
                raise ValueError('scratch input numbering changed during capture')
            if scope == 'switching':
                if current.findtext('active') == active:
                    # CutDirect to the current Program can be suppressed. First switch to another
                    # scratch Colour to cancel a possibly still pending transition.
                    require_ok('CutDirect Input=' + target)
                    wait_for(lambda _, state: state.findtext('active') == target)
                require_ok('CutDirect Input=' + active)
                wait_for(lambda _, state: state.findtext('active') == active)
            if scope in ('switching', 'control'):
                require_ok('PreviewInput Input=' + preview)
            if inverse is not None:
                require_ok(inverse)
            wait_for(lambda body, _: normalise_xml(body) == normalized)
            filename = f'{label}-{"recovered" if recovering else "restored"}.xml'
            connection.observe(time.monotonic() + 1.15)
            closing = wait_for(lambda body, _: normalise_xml(body) == normalized)
            if scope == 'ptz':
                samples.append(pose_sample())
                if not ptz.near(samples[-1]['pose'], baseline_pose):
                    raise ValueError('camera moved again after the return verification window')
            (output / filename).write_bytes(closing)
            record.update(verified=True, file=filename)
            return closing
        finally:
            record['window'] = window(start, started_at)

    def probe(case):
        nonlocal pending
        label, command, scope, _, observed = case
        before_name = f'{label}-before.xml'
        before = connection.command('XML')
        (output / before_name).write_bytes(before)
        if normalise_xml(before) != normalized:
            manifest['restored'] = False
            raise ValueError('scratch state changed before the next contract probe')
        entry = dict(name=label, commands=['FUNCTION ' + command], snapshots=[], before=before_name,
                     completed=False)
        manifest['scenarios'].append(entry)
        if scope == 'ptz':
            samples = entry['poseBefore'] = [pose_sample()]
            connection.observe(time.monotonic() + .15)
            samples.append(pose_sample())
            if not all(ptz.near(item['pose'], baseline_pose) for item in samples):
                raise ValueError('scratch camera started moving before the recall')
        start, started_at = len(transcript), stamp()
        connection.observe(time.monotonic() + .15)
        if scope == 'ptz' and normalise_xml(connection.command('XML')) != normalized:
            manifest['restored'] = False
            raise ValueError('scratch preset changed during the PTZ preflight')
        entry['beforeWindow'] = window(start, started_at)
        start, started_at = len(transcript), stamp()
        entry['transcriptStart'] = start
        manifest['restored'] = False
        pending = entry
        try:
            reply = connection.command(entry['commands'][0])
            entry['replies'] = [reply.decode('utf-8', errors='backslashreplace').removesuffix('\r\n')]
            entry['replyTranscriptIndex'] = len(transcript) - 1
            reply_at = time.monotonic()
            delays = (0, .025, .1, .25, .5, 1.15)
            if scope == 'switching' and not label.startswith('cut-'):
                delays += (2, 3, 4)
            changes = []
            for index, delay in enumerate(delays):
                connection.observe(reply_at + delay)
                name = f'{label}-{index}.xml'
                state = snapshot(name)
                if observed is not None:
                    changes.append(observed(state))
                entry['snapshots'].append(dict(file=name, elapsedNs=stamp()))
            if scope == 'ptz':
                entry['poseAfter'] = pose_sample()
                changes.append(not ptz.near(entry['poseAfter']['pose'], baseline_pose))
                connection.observe(time.monotonic() + .15)
            entry['stateChangeObserved'] = any(changes)
            entry['completed'] = True
        finally:
            entry['observationWindow'] = window(start, started_at)
            entry['transcriptEnd'] = len(transcript)

    try:
        cases = [('subscription-control', 'PreviewInput Input=' + target, 'control', None,
                  lambda state: state.findtext('preview') == target)]
        for group in config['scenarios']:
            if group == 'switching':
                def bus_changed(state):
                    return (state.findtext('active'), state.findtext('preview')) != (active, preview)

                cases.extend((name.lower() + '-omitted-duration', f'{name} Input={wire_guid(roles["target"])}',
                              'switching', None, bus_changed) for name in ('Fade', 'Merge', 'Zoom', 'Wipe', 'Slide'))
                cases.append(('cut-with-input', 'Cut Input=' + target, 'switching', None, bus_changed))
            elif group == 'audio':
                cases.extend(contract_audio_cases(roles['audio'], initial.find('audio/master')))
            else:
                manifest['poseTolerance'] = PtzHelper.TOLERANCE
                manifest['initialPose'] = pose_sample()
                baseline_pose = manifest['initialPose']['pose']
                cases.append(('ptz-virtual-recall',
                              'PTZMoveToVirtualInputPosition Input=' + wire_guid(roles['ptzTarget']),
                              'ptz', None, None))
        for topic in ('TALLY', 'ACTS'):
            record = manifest['subscriptions'][topic] = dict(acknowledged=False, transcriptStart=len(transcript))
            reply = connection.command(f'SUBSCRIBE {topic}')
            record.update(reply=reply.decode('utf-8', errors='backslashreplace').removesuffix('\r\n'),
                          acknowledged=reply == f'SUBSCRIBE OK {topic} Subscribed\r\n'.encode())
            if not record['acknowledged']:
                raise ValueError(f'{topic} subscription was not acknowledged')
        for case in cases:
            try:
                probe(case)
                closing = restore(case)
            except BaseException as error:
                if pending is not None:
                    manifest['captureError'] = str(error) or type(error).__name__
                    try:
                        closing = restore(case, recovering=True)
                    except BaseException as restore_error:
                        manifest['restorationError'] = str(restore_error) or type(restore_error).__name__
                        raise RestoreFailed(f'switcher state was NOT restored; inspect {output}') from restore_error
                    (output / 'restored.xml').write_bytes(closing)
                    manifest['restored'] = True
                raise
            finally:
                pending = None
            (output / 'restored.xml').write_bytes(closing)
            manifest['restored'] = True
            if case[2] == 'control':
                counts = manifest['scenarios'][-1]['observationWindow']['notifications']
                for topic, count in counts.items():
                    manifest['subscriptions'][topic]['controlPushObserved'] = count > 0
                if not all(counts.values()) or not manifest['scenarios'][-1]['stateChangeObserved']:
                    raise ValueError('known Preview change did not demonstrate delivery of both event streams')
        for topic in ('ACTS', 'TALLY'):
            reply = connection.command(f'UNSUBSCRIBE {topic}')
            if reply != f'UNSUBSCRIBE OK {topic} Unsubscribed\r\n'.encode():
                raise ValueError(f'{topic} unsubscribe was not acknowledged')
        manifest['completed'] = True
    except BaseException as error:
        manifest.setdefault('captureError', str(error) or type(error).__name__)
        raise
    finally:
        try:
            if connection is not None:
                connection.close()
        finally:
            try:
                (output / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
            finally:
                write_transcript(output, transcript)
    return manifest


def fixture_inventory(host, port, output, timeout, config_path):
    """Validate a concrete disposable fixture and retain read-only inventory."""
    import hashlib
    config = json.loads(config_path.read_text())
    if not isinstance(config, dict) or config.get('schemaVersion') != 1:
        raise ValueError('fixture config schemaVersion must be 1')
    allowed = {'schemaVersion', 'expectedPreset', 'expectedVersion', 'inputs', 'scenarios'}
    if set(config) - allowed or 'expectedPreset' not in config:
        raise ValueError('fixture config has unknown fields or missing expectedPreset')
    bindings = config.get('inputs', {})
    if not isinstance(bindings, dict) or not isinstance(config.get('scenarios', []), list):
        raise ValueError('fixture inputs must be an object and scenarios an array')
    if config.get('scenarios'):
        raise ValueError('fixture inventory currently supports read-only validation; scenario driving requires a dedicated verified producer')
    transcript = []
    connection = Connection(host, port, timeout, transcript, 1)
    try:
        body = connection.command('XML')
        root = parse_state(body, buses=False)
        actual = root.findtext('preset')
        expected = config['expectedPreset']
        if actual != expected:
            raise ValueError(f'fixture preset mismatch: expected {expected!r}, received {actual!r}')
        if root.findtext('version') != config.get('expectedVersion', '29.0.0.47'):
            raise ValueError('fixture version mismatch')
        if any(root.findtext(name) != 'False' for name in ('recording', 'streaming')):
            raise ValueError('fixture must have recording and streaming disabled')
        items = list(root.find('inputs'))
        for role, binding in bindings.items():
            if not isinstance(binding, dict) or set(binding) != {'key', 'type', 'title'}:
                raise ValueError(f'fixture binding {role} requires key, type and title')
            matches = [item for item in items if item.get('key') == binding['key']]
            if len(matches) != 1 or any(matches[0].get(name) != binding[name] for name in ('type', 'title')):
                raise ValueError(f'fixture binding {role} mismatch')
        output.mkdir(parents=True, exist_ok=False)
        (output / 'baseline.xml').write_bytes(body)
        manifest = dict(schemaVersion=1, mode='fixtureInventory', completed=True,
                        configDigest=hashlib.sha256(config_path.read_bytes()).hexdigest(),
                        baselineDigest=hashlib.sha256(body).hexdigest(), preset=actual,
                        validatedBindings=list(bindings), mutations=0)
        (output / 'manifest.json').write_text(json.dumps(manifest, indent=2)+'\n')
        write_transcript(output, transcript)
        return manifest
    finally:
        connection.close()


def drive_project(host, port, output, timeout, directory):
    import uuid
    import urllib.parse
    def check(state):
        # Documented exception: an unsaved project, or one saved under a
        # scratch name, that holds nothing but Blank inputs.
        preset = state.findtext('preset')
        if (preset and not ntpath.basename(preset).startswith(DISPOSABLE_PREFIX)) or any(item.get('type') != 'Blank' for item in state.find('inputs')):
            raise ValueError('project capture requires the approved unsaved disposable Blank fixture')
        require_outputs_idle(state)

    connection, transcript, initial, root = start_session(host, port, output, timeout, check, buses=False)
    identity = str(uuid.uuid4())
    paths = {suffix: ntpath.join(directory, f'disposable-capture-{identity}-{suffix}.vmix') for suffix in ('a','b')}
    manifest = dict(schemaVersion=1, mode='driveProject', paths=paths, completed=False, restored=False)
    baseline = None
    def project(function, path):
        reply = connection.command('FUNCTION ' + function + ' Value=' + urllib.parse.quote(path, safe=''))
        if not reply.startswith(b'FUNCTION OK'):
            raise ValueError('project function rejected')
        deadline = time.monotonic()+5
        while True:
            body = connection.command('XML')
            if ET.fromstring(body).findtext('preset') == path:
                return body
            if time.monotonic()>deadline:
                raise ValueError('project identity not observed')
            time.sleep(.1)
    def restore():
        if baseline is None:
            raise ValueError('no saved scratch project to reopen; Colour inputs may have been added')
        closing = project('OpenPreset', paths['a'])
        (output / 'restored.xml').write_bytes(closing)
        if normalise_xml(baseline) != normalise_xml(closing):
            raise ValueError('saved scratch project was not exactly restored')
    try:
        (output / 'initial.xml').write_bytes(initial)
        # Default Blank placeholders receive new GUIDs when reloaded. Build
        # the approved disposable fixture from Colour inputs before freezing it.
        for colour in ('%23FF0000', '%2300FF00'):
            connection.command('FUNCTION AddInput Value=Colour|' + colour)
            time.sleep(.2)
        prepared = connection.command('XML')
        if any(item.get('type') != 'Colour' for item in ET.fromstring(prepared).find('inputs')):
            raise ValueError('scratch Colour fixture was not established')
        baseline = project('SavePreset', paths['a'])
        (output / 'baseline.xml').write_bytes(baseline)
        connection.command('FUNCTION AddInput Value=Colour|%23FF0000')
        time.sleep(.2)
        state_b = project('SavePreset', paths['b'])
        (output / 'project-b.xml').write_bytes(state_b)
        state_a = project('OpenPreset', paths['a'])
        (output / 'project-a-reopened.xml').write_bytes(state_a)
        manifest['completed'] = True
    finally:
        finish(output, connection, transcript, manifest, restore)
    return manifest


def drive_fixture(host, port, output, timeout, config_path):
    """Drive only named scenarios on an explicitly configured scratch preset."""
    import hashlib
    import urllib.parse
    if output.exists():
        raise ValueError('capture output must be a new directory')
    config = json.loads(config_path.read_text())
    allowed = {'schemaVersion', 'expectedPreset', 'expectedVersion', 'inputs', 'scenarios',
               'title', 'stinger', 'replay', 'recording'}
    if not isinstance(config, dict) or config.get('schemaVersion') != 1 or set(config) - allowed:
        raise ValueError('invalid fixture driver configuration')
    preset = config.get('expectedPreset')
    if not isinstance(preset, str) or not ntpath.basename(preset).startswith(DISPOSABLE_PREFIX):
        raise ValueError('fixture driver requires a saved scratch capture preset')
    scenarios = config.get('scenarios')
    if not isinstance(scenarios, list) or not scenarios or len(set(scenarios)) != len(scenarios) or set(scenarios) - {'title', 'stinger', 'replay', 'recording'}:
        raise ValueError('fixture scenarios must name distinct supported media scenarios')
    bindings = config.get('inputs', {})
    if not isinstance(bindings, dict):
        raise ValueError('fixture inputs must map roles to GUID/type/title bindings')
    connection = Connection(host, port, timeout, [], 1)
    transcript = connection.transcript
    baseline = root = None
    armed = False
    recording_attempted = False
    recording_stopped = False
    manifest = dict(schemaVersion=1, mode='driveFixture', completed=False, restored=False,
                    configDigest=hashlib.sha256(config_path.read_bytes()).hexdigest(),
                    configuration=config, scenarios=[])
    def binding(role):
        entry = bindings.get(role)
        if not isinstance(entry, dict) or set(entry) != {'key', 'type', 'title'}:
            raise ValueError(f'invalid fixture role {role}')
        matches = [item for item in root.find('inputs') if item.get('key') == entry['key']]
        if len(matches) != 1 or any(matches[0].get(name) != entry[name] for name in ('type', 'title')):
            raise ValueError(f'fixture input mismatch for {role}')
        return matches[0]
    def function(name, **params):
        encoded = urllib.parse.urlencode(params)
        return connection.command('FUNCTION ' + name + (' ' + encoded if encoded else ''))
    def sample(label, seconds):
        deadline = time.monotonic() + seconds
        index = 0
        while True:
            (output / f'{label}-{index}.xml').write_bytes(connection.command('XML'))
            index += 1
            if time.monotonic() >= deadline:
                break
            time.sleep(.05)
    def restore():
        problems = []
        if recording_attempted and not recording_stopped:
            try:
                function('StopRecording')
            except Exception as error:
                problems.append(error)
        reopen = True
        try:
            deadline = time.monotonic() + 5
            while ET.fromstring(connection.command('XML')).findtext('recording') != 'False':
                if time.monotonic() >= deadline:
                    raise ValueError('recording did not stop; preset restoration withheld')
                time.sleep(.05)
        except Exception as error:
            problems.append(error)
            reopen = False
        if reopen:
            try:
                function('OpenPreset', Value=preset)
                time.sleep(.5)
                closing = connection.command('XML')
                (output / 'restored.xml').write_bytes(closing)
                if normalise_xml(baseline) != normalise_xml(closing):
                    raise ValueError('media fixture did not restore saved scratch baseline')
            except Exception as error:
                problems.append(error)
        if problems:
            raise ValueError('; '.join(str(error) for error in problems)) from problems[0]
    try:
        baseline = connection.command('XML')
        root = parse_state(baseline, buses=False)
        require_scratch(root)
        if root.findtext('preset') != preset or root.findtext('version') != config.get('expectedVersion', '29.0.0.47'):
            raise ValueError('fixture preset/version mismatch')
        for role in bindings:
            binding(role)
        # Validate every requested scenario before the first function is sent.
        for name in scenarios:
            item = config.get(name)
            if not isinstance(item, dict):
                raise ValueError(f'missing {name} configuration')
            if name == 'title':
                title = binding(item.get('inputRole'))
                if title.get('type') not in ('GT', 'Xaml', 'Title') or not isinstance(item.get('value'), str):
                    raise ValueError('title scenario requires an existing title input and text value')
                fields = [field for field in title.findall('text') if field.get('name') == item.get('field')]
                if len(fields) != 1:
                    raise ValueError('title field must exist uniquely in baseline XML')
            elif name == 'stinger':
                if type(item.get('slot')) is not int or not 1 <= item['slot'] <= 8:
                    raise ValueError('stinger slot must be 1 through 8')
                if binding(item.get('sourceRole')).get('type') not in ('GT', 'Xaml', 'Title'):
                    raise ValueError('stinger source must be an existing GT/title input')
                binding(item.get('targetRole'))
                binding(item.get('restoreSourceRole'))
            elif name == 'replay':
                if binding(item.get('inputRole')).get('type') != 'Replay' or item.get('channel') not in ('A', 'B'):
                    raise ValueError('replay requires an existing Replay input and channel A or B')
            else:
                if not isinstance(item.get('outputPath'), str) or not ntpath.isabs(item['outputPath']):
                    raise ValueError('recording requires the concrete preconfigured absolute output path')
                if type(item.get('maxSeconds')) not in (int, float) or not 0 < item['maxSeconds'] <= 2:
                    raise ValueError('recording maxSeconds must be positive and at most two')
        output.mkdir(parents=True, exist_ok=False)
        armed = True
        (output / 'baseline.xml').write_bytes(baseline)
        connection.command('SUBSCRIBE TALLY')
        connection.command('SUBSCRIBE ACTS')
        for name in scenarios:
            item = config[name]
            begin = len(transcript)
            if name == 'title':
                target = binding(item['inputRole'])
                old = next(field.text or '' for field in target.findall('text') if field.get('name') == item['field'])
                try:
                    function('SetText', Input=target.get('key'), SelectedName=item['field'], Value=item['value'])
                    sample(name, .2)
                finally:
                    function('SetText', Input=target.get('key'), SelectedName=item['field'], Value=old)
            elif name == 'stinger':
                slot = item['slot']
                try:
                    function(f'SetStingerGTInput{slot}', Input=binding(item['sourceRole']).get('key'))
                    function(f'Stinger{slot}', Input=binding(item['targetRole']).get('key'))
                    sample(name, 5)
                finally:
                    function(f'SetStingerGTInput{slot}', Input=binding(item['restoreSourceRole']).get('key'))
            elif name == 'replay':
                try:
                    function('ReplayPlay', Channel=item['channel'])
                    sample(name, .5)
                finally:
                    function('ReplayPause', Channel=item['channel'])
            else:
                recording_attempted = True
                try:
                    function('StartRecording')
                    sample(name, item['maxSeconds'])
                finally:
                    function('StopRecording')
                    recording_stopped = True
            manifest['scenarios'].append(dict(name=name, transcriptStart=begin, transcriptEnd=len(transcript)))
        manifest['completed'] = True
    finally:
        if armed:
            finish(output, connection, transcript, manifest, restore)
        else:
            connection.close()
    return manifest


def observe_connections(host, port, output, timeout, count, idle_seconds):
    """Observe a bounded number of read-only connections and idle interval."""
    if not 1 <= count <= 24 or not 0 <= idle_seconds <= 90:
        raise ValueError('connection observation bounds are 1..24 clients and 0..90 idle seconds')
    output.mkdir(parents=True, exist_ok=False)
    transcript = []
    connections = []
    manifest = dict(schemaVersion=1, mode='connectionObservation', requested=count,
                    idleSecondsRequested=idle_seconds, accepted=0,
                    responsesBeforeIdle=[], responsesAfterIdle=[], completed=False)
    try:
        for identity in range(1, count + 1):
            connection = Connection(host, port, timeout, transcript, identity)
            connections.append(connection)
            manifest['accepted'] = len(connections)
        for connection in connections:
            manifest['responsesBeforeIdle'].append(connection.command('VERSION').decode().strip())
        start = time.monotonic()
        time.sleep(idle_seconds)
        manifest['idleSecondsObserved'] = time.monotonic() - start
        for connection in connections:
            manifest['responsesAfterIdle'].append(connection.command('VERSION').decode().strip())
        manifest['completed'] = True
    finally:
        for connection in connections:
            connection.close()
        try:
            (output / 'manifest.json').write_text(json.dumps(manifest, indent=2)+'\n')
        finally:
            write_transcript(output, transcript)
    return manifest


def self_test():
    import threading
    listener = socket.socket()
    listener.bind(('127.0.0.1', 0))
    listener.listen(1)
    body = '<vmix><version>Café ✓ 日本</version></vmix>\r\n'.encode()
    errors = []

    def peer():
        try:
            stream, _ = listener.accept()
            with stream, stream.makefile('rb') as reader:
                stream.sendall(b'VERSION OK 29.0.0.47\r\n')
                assert reader.readline() == b'XML\r\n'
                payload = b'TALLY OK 120\r\n' + f'XML {len(body)}\r\n'.encode() + body
                for byte in payload:
                    stream.sendall(bytes([byte]))
        except Exception as error:
            errors.append(error)
        finally:
            listener.close()

    worker = threading.Thread(target=peer)
    worker.start()
    transcript = []
    connection = Connection('127.0.0.1', listener.getsockname()[1], 2, transcript, 1)
    try:
        assert connection.command('XML') == body
        assert transcript[2]['kind'] == 'event'
        assert base64.b64decode(transcript[-1]['base64']) == body
    finally:
        connection.close()
        worker.join(3)
    if errors:
        raise errors[0]
    assert not worker.is_alive()
    print('vMix capture framing self-test passed')


def interlock_self_test():
    """Loopback check that the shared interlock refuses before any FUNCTION."""
    import tempfile
    import threading

    def document(preset, recording='False', streaming='False', numbers=range(1, 9), active=1, virtual={},
                 preview=2, overlays=''):
        """virtual maps input numbers to the titles of PTZ virtual inputs."""
        inputs = ''.join(f'<input key="k{n}" number="{n}" type="Virtual" title="{virtual[n]}">{virtual[n]}</input>'
                         if n in virtual else
                         f'<input key="k{n}" number="{n}" type="Colour" title="C{n}" volume="100" muted="False" '
                         f'solo="False" soloPFL="False" audiobusses="M">C{n}</input>' for n in numbers)
        return (f'<vmix><version>29.0.0.47</version><preset>{preset}</preset><inputs>{inputs}</inputs>'
                f'<overlays>{overlays}</overlays>'
                f'<active>{active}</active><preview>{preview}</preview><recording>{recording}</recording>'
                f'<streaming>{streaming}</streaming><audio><master volume="100" muted="False" '
                f'headphonesVolume="100" /></audio></vmix>\r\n').encode()

    def refused(xml, expected, operation=drive):
        listener = socket.socket()
        listener.bind(('127.0.0.1', 0))
        listener.listen(1)
        listener.settimeout(5)
        received, errors = [], []

        def peer():
            try:
                stream, _ = listener.accept()
                with stream, stream.makefile('rb') as reader:
                    stream.settimeout(5)
                    stream.sendall(b'VERSION OK 29.0.0.47\r\n')
                    for line in reader:
                        received.append(line)
                        if line == b'XML\r\n':
                            stream.sendall(f'XML {len(xml)}\r\n'.encode() + xml)
                        else:
                            stream.sendall(b'FUNCTION OK Completed\r\n')
            except Exception as error:
                errors.append(error)
            finally:
                listener.close()

        worker = threading.Thread(target=peer)
        worker.start()
        with tempfile.TemporaryDirectory() as scratch:
            destination = Path(scratch) / 'capture'
            try:
                operation('127.0.0.1', listener.getsockname()[1], destination, 2)
            except ValueError as error:
                message = str(error)
            else:
                raise AssertionError('interlock accepted a document it must refuse')
            worker.join(5)
            assert not destination.exists(), 'refusal must not create the output directory'
        assert not worker.is_alive() and not errors, errors
        assert expected in message, message
        assert received == [b'XML\r\n'], received
        assert not any(line.startswith(b'FUNCTION') for line in received)

    refused(document('C:\\Users\\User\\Desktop\\dev.vmix'), 'is not a saved scratch preset')
    refused(document('C:\\scratch\\disposable-capture-a.vmix', recording='True'), '<recording> must be')
    refused(document('C:\\scratch\\disposable-capture-a.vmix', numbers=(1, 2, 4)), 'input numbers 3')
    scratch = 'C:\\scratch\\disposable-capture-a.vmix'
    refused(document(scratch, active=3), 'Inputs 3 and 4 must be on neither', drive_gaps)
    refused(document(scratch), 'Input 5 is not a virtual input',
            lambda host, port, output, timeout: drive_gaps(host, port, output, timeout, ptz_input=5))
    refused(document(scratch, numbers=range(1, 9)), 'input numbers 12',
            lambda host, port, output, timeout: drive_gaps(host, port, output, timeout, ptz_input=12))
    refused(document('C:\\Users\\User\\Desktop\\dev.vmix'), 'is not a saved scratch preset', drive_fenced_queries)
    refused(document(scratch, numbers=range(1, 5)), 'input numbers 5', drive_fenced_queries)
    refused(document(scratch, active=4), 'Input 4 is on Program', drive_fenced_queries)
    refused(document(scratch, preview=5), 'Input 5 is on Preview', drive_fenced_queries)
    refused(document(scratch, overlays='<overlay number="1" /><overlay number="2">3</overlay>'),
            'overlays must be empty; overlay 2 shows', drive_fenced_queries)
    refused(document(scratch).replace(b'volume="100" muted="False" solo="False" soloPFL="False" '
                                      b'audiobusses="M">C1<', b'>C1<'),
            'Input 1 must carry audio', drive_volume_fades)
    refused(document(scratch).replace(b'number="1" type="Colour" title="C1" volume="100"',
                                      b'number="1" type="Colour" title="C1" volume="6.25"'),
            'Input 1 must be at fader level 100', drive_volume_fades)
    refused(document(scratch).replace(b'number="2" type="Colour" title="C2" volume="100"',
                                      b'number="2" type="Colour" title="C2" volume="7"'),
            'cannot be restored exactly', drive_volume_fades)
    cameras = {6: 'PTZ - Camera1', 7: 'PTZ - Camera1', 8: 'PTZ - Camera2'}
    for ptz_return, expected in ((5, 'Input 5 is not a virtual input'),
                                 (6, 'Input 6 is not another position'),
                                 (8, 'Input 8 is not another position'),
                                 (12, 'input numbers 12')):
        refused(document(scratch, virtual=cameras), expected,
                lambda host, port, output, timeout: drive_gaps(host, port, output, timeout,
                                                               ptz_input=6, ptz_return=ptz_return))
    with tempfile.TemporaryDirectory() as directory:
        contracts = Path(directory) / 'contracts.json'
        contracts.write_text(json.dumps(dict(
            schemaVersion=1, expectedPreset='C:\\scratch\\disposable-capture-b.vmix', scenarios=['switching'],
            inputs={role: dict(key=str(uuid.UUID(int=number)), type='Colour', title=f'C{number}')
                    for number, role in enumerate(('program', 'preview', 'target'), 1)})))

        def drive_configured_contracts(host, port, output, timeout):
            return drive_contracts(host, port, output, timeout, contracts)

        refused(document('C:\\Users\\User\\Desktop\\dev.vmix'), 'is not a saved scratch preset',
                drive_configured_contracts)
        refused(document(scratch), 'scratch preset/version', drive_configured_contracts)
    listed = (b'<outputs><output type="output" number="1" source="Output" />'
              b'<output type="output" number="2" source="Output" /></outputs><overlays>')
    refused(document('C:\\Users\\User\\Desktop\\dev.vmix'), 'is not a saved scratch preset', drive_output_sources)
    refused(document(scratch), 'it lists none', drive_output_sources)
    refused(document(scratch).replace(b'<overlays>', listed.replace(b'number="2" source="Output"',
                                                                    b'number="2" source="Preview"')),
            'output 2 shows Preview', drive_output_sources)
    refused(document(scratch).replace(b'<overlays>', listed.replace(b'number="2"', b'number="1"')),
            'it lists one twice', drive_output_sources)
    refused(document(scratch, numbers=(1, 2)).replace(b'<overlays>', listed),
            'needs an input that is not a virtual input', drive_output_sources)
    good = parse_state(document('C:\\scratch\\disposable-capture-a.vmix'))
    require_scratch(good, (1, 3))
    print('vMix capture interlock self-test passed')


def manifest_self_test():
    """Loopback check that a capture records MANIFEST_HOST and nowhere names
    the address it connected to: not in the manifest, the XML files or the
    transcript's decoded payloads."""
    import tempfile
    import threading
    listener = socket.socket()
    listener.bind(('127.0.0.1', 0))
    listener.listen(2)
    listener.settimeout(5)
    address, port = listener.getsockname()
    body = b'<vmix><version>29.0.0.47</version></vmix>\r\n'
    errors, workers = [], []

    def serve(stream):
        try:
            with stream, stream.makefile('rb') as reader:
                stream.sendall(b'VERSION OK 29.0.0.47\r\n')
                for line in reader:
                    verb = line.split(b' ', 1)[0].strip()
                    if verb == b'XML':
                        stream.sendall(f'XML {len(body)}\r\n'.encode() + body)
                    else:
                        stream.sendall(verb + b' OK self-test\r\n')
        except Exception as error:
            errors.append(error)

    def accept():
        try:
            for _ in range(2):
                stream, _ = listener.accept()
                stream.settimeout(5)
                worker = threading.Thread(target=serve, args=(stream,))
                worker.start()
                workers.append(worker)
        except Exception as error:
            errors.append(error)
        finally:
            listener.close()

    acceptor = threading.Thread(target=accept)
    acceptor.start()
    with tempfile.TemporaryDirectory() as scratch:
        output = Path(scratch) / 'capture'
        try:
            capture(address, port, output, 2)
        finally:
            acceptor.join(5)
            for worker in workers:
                worker.join(5)
        assert not errors, errors
        assert not acceptor.is_alive() and not any(worker.is_alive() for worker in workers)
        manifest = json.loads((output / 'manifest.json').read_text())
        assert manifest['completed'] and manifest['host'] == MANIFEST_HOST, manifest
        files = {path.name: path.read_bytes() for path in output.iterdir()}
        rows = json.loads(gzip.decompress(files.pop('transcript.json.gz')))
        files['transcript payloads'] = b''.join(base64.b64decode(row['base64']) for row in rows)
        leaked = sorted(name for name, data in files.items() if address.encode() in data)
        assert not leaked, f'capture output names the address it connected to: {leaked}'
    print('vMix capture manifest self-test passed')


def deadline_self_test():
    """Loopback check that a peer trickling a reply that never ends cannot
    hold a command past its deadline, and that its bytes are kept."""
    import threading
    listener = socket.socket()
    listener.bind(('127.0.0.1', 0))
    listener.listen(1)
    listener.settimeout(5)
    stop, errors = threading.Event(), []

    def peer():
        try:
            stream, _ = listener.accept()
            with stream, stream.makefile('rb') as reader:
                stream.sendall(b'VERSION OK 29.0.0.47\r\n')
                assert reader.readline() == b'XML\r\n'
                stream.sendall(b'XML 64\r\n')
                while not stop.wait(.05):
                    stream.sendall(b'<')
        except OSError:
            pass  # the capture closed the connection
        except Exception as error:
            errors.append(error)
        finally:
            listener.close()

    worker = threading.Thread(target=peer)
    worker.start()
    transcript = []
    connection = Connection('127.0.0.1', listener.getsockname()[1], .3, transcript, 1)
    started = time.monotonic()
    try:
        connection.command('XML')
    except TimeoutError:
        elapsed = time.monotonic() - started
    else:
        raise AssertionError('a trickled reply completed')
    finally:
        connection.close()
        stop.set()
        worker.join(3)
    assert not errors, errors
    assert elapsed < 1, f'the reply deadline held the command for {elapsed:.2f} s'
    assert transcript[-1]['kind'] == 'unconsumed', transcript[-1]
    assert set(base64.b64decode(transcript[-1]['base64'])) == {ord('<')}
    print('vMix capture deadline self-test passed')


def ptz_helper_self_test():
    """The helper contract: a pose is one JSON object within range; a failure,
    other output or an overrun is an error, never a pose."""
    def helper(source, timeout=5):
        return PtzHelper([sys.executable, '-I', '-c', source], timeout)

    def rejects(call, message):
        try:
            call()
        except ValueError as error:
            assert message in str(error), str(error)
        else:
            raise AssertionError(f'PTZ helper did not reject: {message}')

    pose = helper('print(\'{"pan": -3.5, "tilt": 2, "zoom": 0.25}\')').pose()
    assert pose == dict(pan=-3.5, tilt=2.0, zoom=.25), pose
    rejects(lambda: helper('import sys; sys.exit("no camera")').pose(), 'no camera')
    rejects(lambda: helper('print("not json")').pose(), 'JSON object')
    rejects(lambda: helper('print(\'{"pan": 200, "tilt": 0, "zoom": 0}\')').pose(), 'pan -180..180')
    rejects(lambda: helper('print(\'{"pan": true, "tilt": 0, "zoom": 0}\')').pose(), 'pan -180..180')
    rejects(lambda: helper('import time; time.sleep(5)', .3).pose(), 'did not finish within')
    errors = helper('import sys; sys.exit("stalled")').return_to(dict(pan=1, tilt=2, zoom=.5))
    assert len(errors) == 1 and errors[0].startswith('move: ') and 'stalled' in errors[0], errors
    print('vMix capture PTZ helper self-test passed')


def contract_inventory_self_test():
    def input_binding(number, kind, title):
        return dict(key=str(uuid.UUID(int=number)), type=kind, title=title)

    def state(preset, identities):
        root = ET.Element('vmix')
        for name, value in dict(preset=preset, version='29.0.0.47', recording='False', streaming='False',
                                fadeToBlack='False').items():
            ET.SubElement(root, name).text = value
        inputs = ET.SubElement(root, 'inputs')
        for number, identity in enumerate(identities, 1):
            ET.SubElement(inputs, 'input', number=str(number), **identity)
        return root

    def rejects(check, message):
        try:
            check()
        except ValueError as error:
            assert message in str(error), str(error)
        else:
            raise AssertionError(f'contract inventory did not reject {message}')

    bindings = {role: input_binding(number, 'Colour', role)
                for number, role in enumerate(('program', 'preview', 'target'), 1)}
    role_inputs = list(bindings.values())
    preset = r'C:\scratch\disposable-capture-test.vmix'
    plain = dict(schemaVersion=1, expectedPreset=preset, inputs=bindings, scenarios=['switching'])
    contracts_configuration(plain)
    assert set(contracts_inventory(plain, state(preset, role_inputs))) == set(bindings)

    spectator = input_binding(10, 'NDI', 'Retained camera')
    config = dict(plain, retainedInputs=[spectator])
    identities = [*role_inputs, spectator]
    contracts_configuration(config)
    assert set(contracts_inventory(config, state(preset, identities))) == set(bindings)
    rejects(lambda: contracts_inventory(plain, state(preset, identities)), 'exactly the configured')
    rejects(lambda: contracts_inventory(config, state(preset, role_inputs)), 'exactly the configured')
    rejects(lambda: contracts_inventory(config, state(preset, [*identities, input_binding(11, 'NDI', 'Extra')])),
            'exactly the configured')
    rejects(lambda: contracts_inventory(config, state(preset, [*role_inputs, dict(spectator, title='Changed')])),
            'binding mismatch for retainedInputs[0]')
    rejects(lambda: contracts_inventory(config, state(r'D:\scratch\disposable-capture-test.vmix', identities)),
            'scratch preset/version')
    same_guid = dict(spectator, key=spectator['key'].upper())
    rejects(lambda: contracts_configuration(dict(config, retainedInputs=[spectator, same_guid])), 'repeated')
    rejects(lambda: contracts_configuration(dict(config, retainedInputs=[bindings['program']])), 'repeated')
    rejects(lambda: contracts_configuration(dict(config, retainedInputs=spectator)), 'must be an array')
    rejects(lambda: contracts_configuration(dict(config, expectedPreset=r'C:\scratch\show.vmix')), DISPOSABLE_PREFIX)
    rejects(lambda: contracts_configuration(dict(config, camera=dict(port=1))), 'schemaVersion 1')
    print('vMix capture contract inventory self-test passed')


def contract_capture_self_test():
    """Drive the contract mode against a scripted switcher and PTZ helper: a
    complete run; a run whose FUNCTION reply is lost, which must recover the
    scratch state on a second connection; and a run whose recovery is refused,
    which must report the switcher NOT restored."""
    import tempfile
    from types import SimpleNamespace
    from unittest.mock import patch

    types = dict(program='Colour', preview='Colour', target='Colour', audio='AudioFile', ptzSource='Camera',
                 ptzTarget='Virtual')
    bindings = {role: dict(key=f'abcdef{number:02}-1234-4321-9ABC-00DEADBEEF01', type=kind, title=role)
                for number, (role, kind) in enumerate(types.items(), 1)}
    switch_guid = 'abcdef03%2D1234%2D4321%2D9ABC%2D00DEADBEEF01'
    virtual_guid = 'abcdef06%2D1234%2D4321%2D9ABC%2D00DEADBEEF01'
    preset = r'C:\captures\disposable-capture-test.vmix'
    config = dict(schemaVersion=1, expectedPreset=preset, scenarios=['switching', 'audio', 'ptz'], inputs=bindings)
    baseline_pose = dict(pan=1.0, tilt=2.0, zoom=.2)
    baseline_state = dict(active='1', preview='2', volume='100', muted='False', master='100', headphones='100')
    # A scripted camera: its pose lives in a JSON file that the switcher stub
    # also moves when it receives the PTZ recall.
    helper_source = (
        'import json, sys\n'
        'path, operation, *values = sys.argv[1:]\n'
        'with open(path) as handle:\n'
        '    camera = json.load(handle)\n'
        'if operation == "pose":\n'
        '    print(json.dumps(camera["pose"]))\n'
        'elif operation == "move":\n'
        '    camera["pose"] = dict(zip(("pan", "tilt", "zoom"), map(float, values)))\n'
        '    camera["moves"].append(values)\n'
        '    with open(path, "w") as handle:\n'
        '        json.dump(camera, handle)\n'
        'else:\n'
        '    sys.exit("unknown operation " + operation)\n')

    class FakeConnection(Connection):
        def __init__(self, host, port, timeout, transcript, identity, origin=None):
            self.transcript, self.identity = transcript, identity
            self.origin = time.monotonic_ns() if origin is None else origin
            self.record('received', 'banner', b'VERSION OK 29.0.0.47\r\n')

        def command(self, command):
            prefix, _, params = command.partition(' ')
            self.record('sent', 'command', (command + '\r\n').encode())
            if prefix == 'XML':
                root = ET.Element('vmix')
                for label, value in dict(version='29.0.0.47', preset=preset, active=state['active'],
                                         preview=state['preview'], recording='False', streaming='False',
                                         fadeToBlack='False').items():
                    ET.SubElement(root, label).text = value
                inputs = ET.SubElement(root, 'inputs')
                for number, (role, item) in enumerate(bindings.items(), 1):
                    attributes = (dict(state='Paused', volume=state['volume'], muted=state['muted'])
                                  if role == 'audio' else {})
                    ET.SubElement(inputs, 'input', number=str(number), **item, **attributes)
                ET.SubElement(ET.SubElement(root, 'audio'), 'master', volume=state['master'],
                              headphonesVolume=state['headphones'])
                xml = ET.tostring(root) + b'\r\n'
                self.record('received', 'reply', f'XML {len(xml)}\r\n'.encode())
                self.record('received', 'xmlBody', xml)
                return xml
            if prefix == 'SUBSCRIBE':
                reply = f'SUBSCRIBE OK {params} Subscribed\r\n'.encode()
            elif prefix == 'UNSUBSCRIBE':
                reply = f'UNSUBSCRIBE OK {params} Unsubscribed\r\n'.encode()
            elif self.identity == 2 and run == 'unrecoverable':
                recovery_commands.append(command)
                reply = b'FUNCTION ER Refused by the test switcher\r\n'
            else:
                if self.identity == 2:
                    recovery_commands.append(command)
                name = params.split(' ', 1)[0]
                if name in ('Fade', 'Merge', 'Zoom', 'Wipe', 'Slide'):
                    assert params == f'{name} Input={switch_guid}'
                    state['active'] = '3'
                    if run != 'complete':
                        raise TimeoutError('the test switcher lost the FUNCTION reply')
                elif params.startswith('PreviewInput Input='):
                    state['preview'] = params[-1]
                    self.record('received', 'event', b'TALLY OK 102\r\n')
                    self.record('received', 'event', b'ACTS OK InputPreview 3 1\r\n')
                elif name in ('CutDirect', 'Cut'):
                    state['active'] = params[-1]
                elif name in ('SetVolume', 'SetVolumeFade', 'SetMasterVolume', 'SetHeadphonesVolume'):
                    attribute = {'SetMasterVolume': 'master', 'SetHeadphonesVolume': 'headphones'}.get(name, 'volume')
                    level = int(params.split('Value=')[-1].split('%2C')[0])
                    state[attribute] = '100' if level == 100 else '6.25'
                elif name in ('AudioOn', 'AudioOff'):
                    state['muted'] = 'True' if name == 'AudioOff' else 'False'
                elif name == 'PTZMoveToVirtualInputPosition':
                    assert params == f'{name} Input={virtual_guid}'
                    camera = json.loads(camera_path.read_text())
                    camera['pose'] = dict(pan=10.0, tilt=20.0, zoom=.6)
                    camera_path.write_text(json.dumps(camera))
                else:
                    raise AssertionError(f'unexpected stub command {command}')
                reply = b'FUNCTION OK Completed\r\n'
            self.record('received', 'reply', reply)
            return reply

        def observe(self, deadline):
            clock[0] = max(clock[0], deadline)

        def close(self):
            pass

    with tempfile.TemporaryDirectory() as directory:
        directory = Path(directory)
        fixture = directory / 'fixture.json'
        fixture.write_text(json.dumps(config))
        helper_path = directory / 'camera.py'
        helper_path.write_text(helper_source)
        camera_path = directory / 'camera.json'
        helper = [sys.executable, '-I', str(helper_path), str(camera_path)]
        switching = directory / 'switching.json'
        switching.write_text(json.dumps(dict(config, scenarios=['switching'], inputs={
            role: bindings[role] for role in ('program', 'preview', 'target')})))
        # Before any socket: a PTZ group without a helper, and a helper without one.
        for arguments in ((fixture, None), (switching, helper)):
            try:
                drive_contracts('vmix.test', 8099, directory / 'refused', 1, *arguments)
            except ValueError as error:
                assert 'require each other' in str(error), error
            else:
                raise AssertionError(f'contract capture accepted {arguments}')
            assert not (directory / 'refused').exists()
        for run in ('complete', 'lost', 'unrecoverable'):
            output = directory / run
            state = baseline_state.copy()
            camera_path.write_text(json.dumps(dict(pose=baseline_pose, moves=[])))
            recovery_commands, clock = [], [0.0]
            fake_time = SimpleNamespace(monotonic=lambda: clock[0], monotonic_ns=lambda: int(clock[0] * 1_000_000_000),
                                        sleep=lambda seconds: clock.__setitem__(0, clock[0] + seconds))
            with patch.multiple(sys.modules[__name__], Connection=FakeConnection, time=fake_time):
                try:
                    drive_contracts('vmix.test', 8099, output, 1, fixture, helper)
                except RestoreFailed as error:
                    assert run == 'unrecoverable' and 'NOT restored' in str(error), error
                except TimeoutError as error:
                    assert run == 'lost' and str(error) == 'the test switcher lost the FUNCTION reply', error
                else:
                    assert run == 'complete', f'the {run} run did not surface its failure'
            manifest = json.loads((output / 'manifest.json').read_text())
            frames = json.loads(gzip.decompress((output / 'transcript.json.gz').read_bytes()))
            sent = [base64.b64decode(frame['base64']) for frame in frames if frame['direction'] == 'sent']
            camera = json.loads(camera_path.read_text())
            assert manifest['host'] == MANIFEST_HOST and manifest['initialPose']['pose'] == baseline_pose
            assert all(topic['acknowledged'] and topic['controlPushObserved']
                       for topic in manifest['subscriptions'].values())
            assert f'FUNCTION Fade Input={switch_guid}\r\n'.encode() in sent
            if run == 'unrecoverable':
                assert not manifest['restored'] and not manifest['completed']
                assert manifest['captureError'] and manifest['restorationError']
                assert recovery_commands == ['FUNCTION CutDirect Input=1']
                continue
            assert manifest['restored'] and manifest['completed'] is (run == 'complete')
            assert (output / 'restored.xml').read_bytes() == (output / 'baseline.xml').read_bytes()
            if run == 'lost':
                case = manifest['scenarios'][-1]
                assert case['name'] == 'fade-omitted-duration' and not case['completed']
                assert case['recovery']['verified']
                assert recovery_commands == ['FUNCTION CutDirect Input=1', 'FUNCTION PreviewInput Input=2']
                continue
            assert all(case['completed'] and case['restoration']['verified'] and case['stateChangeObserved']
                       for case in manifest['scenarios'])
            assert all((output / snapshot['file']).is_file()
                       for case in manifest['scenarios'] for snapshot in case['snapshots'])
            recall = next(case for case in manifest['scenarios'] if case['name'] == 'ptz-virtual-recall')
            recall_frames = frames[recall['transcriptStart']:recall['transcriptEnd']]
            recall_bodies = [base64.b64decode(frame['base64']) for frame in recall_frames if frame['kind'] == 'xmlBody']
            assert len(recall['snapshots']) == 6
            assert [(output / snapshot['file']).read_bytes() for snapshot in recall['snapshots']] == recall_bodies
            assert b'FUNCTION Cut Input=3\r\n' in sent
            assert b'FUNCTION SetVolumeFade Input=4&Value=50%2C200\r\n' in sent
            assert f'FUNCTION PTZMoveToVirtualInputPosition Input={virtual_guid}\r\n'.encode() in sent
            assert recall['poseAfter']['pose'] == dict(pan=10.0, tilt=20.0, zoom=.6)
            assert camera['moves'] == [['1.0', '2.0', '0.2']] and camera['pose'] == baseline_pose, camera
            first, *_, settled, final = recall['restoration']['poseSamples']
            assert settled['elapsedNs'] - first['elapsedNs'] >= 1_150_000_000
            assert final['elapsedNs'] - settled['elapsedNs'] >= 1_100_000_000
    print('vMix capture contract self-test passed')


def fenced_queries_self_test():
    """Drive --drive-fenced-queries against a scripted switcher on loopback.
    The switcher pushes a cut's TALLY and ACTS changes to the subscribed
    connection ahead of the cut's reply, takes cuts from the second
    connection, and answers the first TALLY after its fence, which the
    capture must record after the fence rather than take for the answer."""
    import tempfile
    import threading
    from unittest.mock import patch

    preset = r'C:\scratch\disposable-capture-fenced.vmix'
    lock = threading.Lock()
    state = dict(active='3', preview='2')
    subscribed = {}
    deferred = [1]
    errors, workers = [], []
    listener = socket.socket()
    listener.bind(('127.0.0.1', 0))
    listener.listen(2)
    listener.settimeout(5)
    port = listener.getsockname()[1]

    def tally():
        return ''.join('1' if str(n) == state['active'] else '2' if str(n) == state['preview'] else '0'
                       for n in range(1, 7))

    def document():
        inputs = ''.join(f'<input key="k{n}" number="{n}" type="Colour" title="C{n}">C{n}</input>' for n in range(1, 7))
        return (f'<vmix><version>29.0.0.47</version><preset>{preset}</preset><inputs>{inputs}</inputs>'
                '<overlays><overlay number="1" /><overlay number="2" /></overlays>'
                f'<active>{state["active"]}</active><preview>{state["preview"]}</preview>'
                '<recording>False</recording><streaming>False</streaming></vmix>\r\n').encode()

    def push(lines):
        for stream, topics in subscribed.items():
            data = b''.join(f'{line}\r\n'.encode() for line in lines if line.split(' ', 1)[0] in topics)
            if data:
                stream.sendall(data)

    def respond(stream, command, held):
        verb, _, argument = command.partition(' ')
        if command == 'XML':
            body = document()
            return f'XML {len(body)}\r\n'.encode() + body
        if verb == 'SUBSCRIBE':
            subscribed.setdefault(stream, set()).add(argument)
            first = f'TALLY OK {tally()}\r\n' if argument == 'TALLY' else ''
            return f'SUBSCRIBE OK {argument} Subscribed\r\n{first}'.encode()
        if verb == 'UNSUBSCRIBE':
            subscribed.setdefault(stream, set()).discard(argument)
            return f'UNSUBSCRIBE OK {argument} Unsubscribed\r\n'.encode()
        if verb == 'FUNCTION':
            name, _, number = argument.partition(' Input=')
            bus, activator = dict(CutDirect=('active', 'Input'), PreviewInput=('preview', 'InputPreview'))[name]
            old, state[bus] = state[bus], number
            push([f'TALLY OK {tally()}', f'ACTS OK {activator} {old} 0', f'ACTS OK {activator} {number} 1'])
            return b'FUNCTION OK Completed\r\n'
        if command == 'TALLY':
            reply = f'TALLY OK {tally()}\r\n'.encode()
            if deferred[0]:
                deferred[0] -= 1
                held.append(reply)
                return b''
            return reply
        if command == 'ACTS Input':
            return f'ACTS OK Input {state["active"]} 1\r\n'.encode()
        if command == 'ACTS Overlay1':
            return b'ACTS ER No Input\r\n'
        if command == 'VERSION':
            reply = b'VERSION OK 29.0.0.47\r\n' + b''.join(held)
            held.clear()
            return reply
        raise AssertionError(f'unexpected command {command!r}')

    def serve(stream):
        held = []
        try:
            with stream, stream.makefile('rb') as reader:
                stream.sendall(b'VERSION OK 29.0.0.47\r\n')
                for line in reader:
                    with lock:
                        reply = respond(stream, line.decode().rstrip('\r\n'), held)
                        if reply:
                            stream.sendall(reply)
        except Exception as error:
            errors.append(error)
        finally:
            with lock:
                subscribed.pop(stream, None)

    def accept():
        try:
            for _ in range(2):
                stream, _ = listener.accept()
                stream.settimeout(10)
                worker = threading.Thread(target=serve, args=(stream,))
                worker.start()
                workers.append(worker)
        except Exception as error:
            errors.append(error)
        finally:
            listener.close()

    acceptor = threading.Thread(target=accept)
    acceptor.start()
    with tempfile.TemporaryDirectory() as scratch, \
            patch.object(sys.modules[__name__], 'FENCE_SETTLE_SECONDS', .05):
        output = Path(scratch) / 'capture'
        try:
            manifest = drive_fenced_queries('127.0.0.1', port, output, 2)
        finally:
            acceptor.join(5)
            for worker in workers:
                worker.join(5)
        assert not errors, errors
        assert not acceptor.is_alive() and not any(worker.is_alive() for worker in workers)
        assert manifest['completed'] and manifest['restored'], manifest
        assert json.loads((output / 'manifest.json').read_text())['scenarios'] == manifest['scenarios']
        assert (output / 'restored.xml').read_bytes() == (output / 'baseline.xml').read_bytes()
        rows = json.loads(gzip.decompress((output / 'transcript.json.gz').read_bytes()))
        payloads = [base64.b64decode(row['base64']) for row in rows]
        scenarios = {scenario['name']: scenario for scenario in manifest['scenarios']}
        orders = ('4-then-5', '5-then-4')
        assert list(scenarios) == ['tally-unraced', 'activator-unraced',
                                   *(f'{kind}-cut-{order}' for kind in ('tally-pipelined', 'activator-pipelined',
                                                                        'tally-second-connection',
                                                                        'activator-second-connection')
                                     for order in orders),
                                   'overlay-refused'], list(scenarios)
        # On the subscribed connection every TALLY OK and ACTS OK line is an
        # event, the queries' answers included, and every other line a reply.
        for row, payload in zip(rows, payloads):
            if row['connection'] == 1 and row['direction'] == 'received' and row['kind'] != 'banner':
                expected = 'xmlBody' if row['kind'] == 'xmlBody' else fenced_kind(payload)
                assert row['kind'] == expected, (row['kind'], payload)
        # A query and its fence go out in one write, with a pipelined cut in
        # the same write, or right after the racing cut on the second
        # connection.
        writes = [(row['connection'], payload) for row, payload in zip(rows, payloads) if row['direction'] == 'sent']
        assert (1, b'FUNCTION CutDirect Input=4\r\nTALLY\r\nVERSION\r\n') in writes
        assert (1, b'FUNCTION CutDirect Input=5\r\nACTS Input\r\nVERSION\r\n') in writes
        for index, (identity, payload) in enumerate(writes):
            if identity == 2:
                assert payload.startswith(b'FUNCTION CutDirect Input='), payload
                assert writes[index + 1][0] == 1 and writes[index + 1][1].endswith(b'\r\nVERSION\r\n')
        # The first TALLY was answered after its fence: nothing before the
        # fence answers it, and its reply follows the fence.
        late = scenarios['tally-unraced']['exchanges']
        assert late[0]['lines'] == [dict(kind='reply', line='VERSION OK 29.0.0.47')], late
        assert late[0]['answer'] is None and late[0]['answers'] == [], late
        assert late[0]['afterFence'] == [dict(kind='event', line='TALLY OK 021000')], late
        # A pipelined cut: its pushes and reply, the query's answer, the fence.
        cuts = scenarios['activator-pipelined-cut-4-then-5']['exchanges']
        assert [(line['kind'], line['line']) for line in cuts[0]['lines']] == [
            ('event', 'TALLY OK 020100'), ('event', 'ACTS OK Input 3 0'), ('event', 'ACTS OK Input 4 1'),
            ('reply', 'FUNCTION OK Completed'), ('event', 'ACTS OK Input 4 1'),
            ('reply', 'VERSION OK 29.0.0.47')], cuts
        assert cuts[0]['answers'] == ['ACTS OK Input 3 0', 'ACTS OK Input 4 1', 'ACTS OK Input 4 1'], cuts
        assert [exchange['answer'] for exchange in cuts] == ['ACTS OK Input 4 1', 'ACTS OK Input 5 1'], cuts
        assert cuts[1]['commands'] == ['FUNCTION CutDirect Input=5', 'ACTS Input', 'VERSION'], cuts
        assert all(exchange['race'] is None for exchange in cuts)
        # A cut on the second connection, answered there.
        raced = scenarios['tally-second-connection-cut-5-then-4']['exchanges']
        assert [exchange['race'] for exchange in raced] == [
            dict(connection=2, command=f'FUNCTION CutDirect Input={number}', reply='FUNCTION OK Completed')
            for number in (5, 4)], raced
        assert all(exchange['commands'] == ['TALLY', 'VERSION'] and exchange['answer'].startswith('TALLY OK ')
                   for exchange in raced), raced
        # A refusal answers the query too.
        refusal = scenarios['overlay-refused']['exchanges']
        assert refusal[0]['lines'] == [dict(kind='reply', line='ACTS ER No Input'),
                                       dict(kind='reply', line='VERSION OK 29.0.0.47')], refusal
        assert refusal[0]['answer'] == 'ACTS ER No Input', refusal
        assert all(scenario['restored'] for scenario in scenarios.values())
    print('vMix capture fenced query self-test passed')


def output_sources_self_test():
    """Drive --drive-output-sources against a scripted switcher on loopback:
    a complete run; a run whose connection the switcher closes with an output
    changed, which must restore it on a second connection; and a run in which
    the switcher will not set one output back, which must report that the
    state was not restored. The switcher writes a function's Value as its
    output's source and pushes a TALLY line with every SetOutput4. Both stand
    in for vMix only as far as the capture needs: neither says what vMix
    does."""
    import tempfile
    import threading
    from unittest.mock import patch

    preset = r'C:\scratch\disposable-capture-outputs.vmix'
    key = '0a1b2c3d-0000-4000-8000-00000000000e'
    addressed = dict(SetOutput2=('output', '2'), SetOutput3=('output', '3'), SetOutput4=('output', '4'),
                     SetOutputExternal2=('output', '2'), SetOutputFullscreen=('fullscreen', '1'),
                     SetOutputFullscreen2=('fullscreen', '2'))

    def run(fault):
        lock = threading.Lock()
        sources = {(kind, str(number)): 'Output' for kind, count in (('fullscreen', 2), ('output', 4))
                   for number in range(1, count + 1)}
        subscribed, functions, closed, errors, workers = {}, [], [], [], []
        listener = socket.socket()
        listener.bind(('127.0.0.1', 0))
        listener.listen(2)
        listener.settimeout(5)
        port = listener.getsockname()[1]

        def document():
            # Input 1 is virtual, Inputs 2 and 3 are on the buses: Input 4 is
            # the one the capture may name.
            inputs = ('<input key="k1" number="1" type="Virtual" title="PTZ">PTZ</input>'
                      + ''.join(f'<input key="k{n}" number="{n}" type="Colour" title="C{n}">C{n}</input>'
                                for n in (2, 3))
                      + f'<input key="{key}" number="4" type="Colour" title="C4">C4</input>')
            outputs = ''.join(f'<output type="{kind}" number="{number}" source="{source}" />'
                              for (kind, number), source in sources.items())
            return (f'<vmix><version>29.0.0.47</version><preset>{preset}</preset><inputs>{inputs}</inputs>'
                    f'<outputs>{outputs}</outputs><active>2</active><preview>3</preview>'
                    '<recording>False</recording><streaming>False</streaming></vmix>\r\n').encode()

        def respond(stream, command):
            """The reply to command, or None to close the connection."""
            verb, _, argument = command.partition(' ')
            if command == 'XML':
                body = document()
                return f'XML {len(body)}\r\n'.encode() + body
            if verb == 'SUBSCRIBE':
                subscribed.setdefault(stream, set()).add(argument)
                first = 'TALLY OK 0120\r\n' if argument == 'TALLY' else ''
                return f'SUBSCRIBE OK {argument} Subscribed\r\n{first}'.encode()
            if verb == 'UNSUBSCRIBE':
                subscribed.setdefault(stream, set()).discard(argument)
                return f'UNSUBSCRIBE OK {argument} Unsubscribed\r\n'.encode()
            if verb != 'FUNCTION':
                raise AssertionError(f'unexpected command {command!r}')
            functions.append(argument)
            name, _, query = argument.partition(' ')
            value = dict(pair.partition('=')[::2] for pair in query.split('&')).get('Value')
            if value is not None and not (fault == 'stuck' and argument == 'SetOutput3 Value=Output'):
                sources[addressed[name]] = value
            if name == 'SetOutput4':
                if fault == 'closed' and not closed:
                    closed.append(stream)
                    return None
                for other, topics in subscribed.items():
                    if 'TALLY' in topics:
                        other.sendall(b'TALLY OK 0120\r\n')
            return b'FUNCTION OK Completed\r\n'

        def serve(stream):
            try:
                with stream, stream.makefile('rb') as reader:
                    stream.sendall(b'VERSION OK 29.0.0.47\r\n')
                    for line in reader:
                        with lock:
                            reply = respond(stream, line.decode().rstrip('\r\n'))
                            if reply is None:
                                break
                            stream.sendall(reply)
            except ConnectionError as error:
                # A capture that fails closes its subscribed connection with
                # pushes unread, which resets it.
                if fault is None:
                    errors.append(error)
            except Exception as error:
                errors.append(error)
            finally:
                with lock:
                    subscribed.pop(stream, None)

        def accept():
            try:
                for _ in range(1 if fault is None else 2):
                    stream, _ = listener.accept()
                    stream.settimeout(10)
                    worker = threading.Thread(target=serve, args=(stream,))
                    worker.start()
                    workers.append(worker)
            except Exception as error:
                errors.append(error)
            finally:
                listener.close()

        acceptor = threading.Thread(target=accept)
        acceptor.start()
        with tempfile.TemporaryDirectory() as scratch:
            output = Path(scratch) / 'capture'
            failure = None
            try:
                drive_output_sources('127.0.0.1', port, output, 2)
            except ValueError as error:
                failure = error
            finally:
                acceptor.join(5)
                for worker in workers:
                    worker.join(5)
            assert not errors, errors
            assert not acceptor.is_alive() and not any(worker.is_alive() for worker in workers)
            files = {path.name: path.read_bytes() for path in output.iterdir()}
        return dict(failure=failure, functions=functions, files=files,
                    manifest=json.loads(files['manifest.json']),
                    rows=json.loads(gzip.decompress(files['transcript.json.gz'])))

    module = sys.modules[__name__]
    with patch.object(module, 'OUTPUT_SAMPLE_OFFSETS', (0, .01)), \
            patch.object(module, 'OUTPUT_QUIET_SECONDS', .02), \
            patch.object(module, 'OUTPUT_RESTORE_SECONDS', .3):
        complete, closed, stuck = run(None), run('closed'), run('stuck')

    manifest = complete['manifest']
    assert complete['failure'] is None and manifest['completed'] and manifest['restored'], complete['failure']
    assert manifest['mode'] == 'driveOutputSources', manifest
    assert manifest['input'] == dict(number=4, key=key, title='C4'), manifest
    assert complete['files']['restored.xml'] == complete['files']['baseline.xml']
    scenarios = {scenario['name']: scenario for scenario in manifest['scenarios']}
    slots = ('output2', 'output3', 'output4', 'external2', 'fullscreen', 'fullscreen2')
    assert list(scenarios) == [f'{slot}-{source}' for source in ('preview', 'input') for slot in slots] + [
        'output2-multiview', 'output2-replay', 'output2-mix-0', 'output2-mix-1', 'output2-mix-2', 'output2-output',
        'output2-input-key', 'output2-input-key-other-case', 'output2-input-title',
        'output2-input-title-other-case', 'output2-sequence', 'output2-input-unlisted', 'output2-value-other-case',
        'output2-value-unknown', 'output2-value-unknown-after-multiview', 'output2-value-empty',
        'output2-value-missing'], list(scenarios)
    # Only the six functions go out, and the only inputs they name are Input
    # 4, by number and by key and title in both cases, and the unlisted
    # number.
    assert {function.partition(' ')[0] for function in complete['functions']} == set(OUTPUT_FUNCTIONS)
    named = {function.partition('Input=')[2] for function in complete['functions'] if 'Input=' in function}
    assert named == {'4', '5', wire_token(key), wire_token(key.upper()), 'C4', 'c4'}, named
    # A change is recorded against the baseline row and undone by the
    # function that made it; a case that changes nothing sends nothing more.
    row = dict(type='output', number='3', source='Output')
    assert scenarios['output3-preview']['steps'][0]['changes'] == [
        dict(type='output', number='3', was=row, now=dict(row, source='Preview'))], scenarios['output3-preview']
    assert scenarios['output3-preview']['restoredBy'] == [
        dict(command='FUNCTION SetOutput3 Value=Output', reply='FUNCTION OK Completed')]
    for name in ('output2-output', 'output2-value-missing'):
        assert scenarios[name]['steps'][0]['changes'] == [] and scenarios[name]['restoredBy'] == [], scenarios[name]
    # Each step of the run is compared with the baseline, and its last step
    # leaves nothing to restore.
    run_of_sources = scenarios['output2-sequence']
    assert [step['changes'][0]['now']['source'] if step['changes'] else None for step in run_of_sources['steps']] == [
        'Preview', 'Input', 'MultiView', 'Mix', 'Replay', 'Input', None], run_of_sources
    assert run_of_sources['restoredBy'] == []
    # The push that follows SUBSCRIBE TALLY is read before the first case;
    # a push is recorded with the case it arrives in.
    assert scenarios['output2-preview']['events'] == [], scenarios['output2-preview']
    assert scenarios['output4-preview']['events'] == ['TALLY OK 0120'] * 2, scenarios['output4-preview']
    for scenario in scenarios.values():
        assert scenario['transcriptStart'] < scenario['restoreStart'] < scenario['transcriptEnd'], scenario
        for step in scenario['steps']:
            assert step['reply'] == 'FUNCTION OK Completed' and not step['outsideOutputs'], step
            assert [complete['rows'][sample['transcriptRow']]['kind'] for sample in step['samples']] == ['xmlBody'] * 2

    # A closed connection: the capture fails, and the output is set back on
    # a second connection.
    manifest = closed['manifest']
    assert isinstance(closed['failure'], ValueError) and not isinstance(closed['failure'], RestoreFailed), closed
    assert not manifest['completed'] and manifest['restored'], manifest
    assert {row['connection'] for row in closed['rows']} == {1, 2}
    assert closed['functions'][-6:] == [f'{name} Value=Output' for name in OUTPUT_FUNCTIONS], closed['functions']
    assert closed['files']['restored.xml'] == closed['files']['baseline.xml']

    # An output that will not go back: the capture says so and keeps the
    # document that differs.
    manifest = stuck['manifest']
    assert isinstance(stuck['failure'], RestoreFailed) and 'NOT restored' in str(stuck['failure']), stuck['failure']
    assert not manifest['completed'] and not manifest['restored'], manifest
    assert 'restore-mismatch.xml' in stuck['files'] and 'restored.xml' not in stuck['files'], list(stuck['files'])
    print('vMix capture output source self-test passed')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--host')
    parser.add_argument('--port', type=int, default=8099)
    parser.add_argument('--output', type=Path)
    parser.add_argument('--timeout', type=float, default=2)
    parser.add_argument('--self-test', action='store_true')
    parser.add_argument('--idle-seconds', type=float, default=None, help='idle window for explicit connection observation, at most 90 seconds')
    parser.add_argument('--streaming-unconfigured', action='store_true', help='operator verified that all streaming destinations are unconfigured')
    parser.add_argument('--ptz-virtual-input', type=int, help='with --drive-gaps: the PTZ virtual input whose camera the operator agreed may move')
    parser.add_argument('--ptz-return-input', type=int, help='with --ptz-virtual-input: another PTZ virtual input of the same camera, to move it back to afterwards')
    parser.add_argument('--ptz-helper', help='with --drive-contracts-config: the command that reads and moves the scratch camera, split like a POSIX shell (docs/simulator.md)')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--drive-contracts-config', type=Path, help='capture the switching, audio and PTZ contract cases on the scratch fixture a configuration names')
    mode.add_argument('--connection-count', type=int, help='explicit read-only connection observation, at most 24 clients')
    mode.add_argument('--drive-project-directory', help='save two new UUID scratch projects in the explicitly approved Windows directory')
    mode.add_argument('--drive-fixture-config', type=Path, help='drive explicitly configured title, stinger, replay or recording scratch scenarios')
    mode.add_argument('--fixture-config', type=Path, help='validate an explicit disposable fixture without driving it')
    mode.add_argument('--drive-cut-interrupt', action='store_true', help='capture a cut interrupting a pending fade')
    mode.add_argument('--drive-output-edges', action='store_true', help='capture cut, overlay Off and Fade to Black on a saved Colour scratch preset')
    mode.add_argument('--edge-queries', action='store_true', help='bounded protocol edge and reversible bus capture')
    mode.add_argument('--drive-catalog', action='store_true', help='create and remove one identified Colour input')
    mode.add_argument('--drive-events', action='store_true', help='explicitly mutate and restore event scenarios')
    mode.add_argument('--drive', action='store_true', help='explicitly mutate and restore switching/audio state')
    mode.add_argument('--drive-gaps', action='store_true', help='capture transitions without Duration, Cut with an Input and audio pushes')
    mode.add_argument('--drive-volume-fades', action='store_true', help='capture SetVolumeFade on Input 1 across durations, directions and targets')
    mode.add_argument('--drive-fenced-queries', action='store_true', help='capture TALLY and ACTS queries fenced by VERSION on a subscribed connection, unraced and raced by cuts to Inputs 4 and 5')
    mode.add_argument('--drive-output-sources', action='store_true', help='capture what the SetOutput functions do to the outputs the state document lists')
    args = parser.parse_args()
    if args.self_test:
        self_test()
        deadline_self_test()
        interlock_self_test()
        manifest_self_test()
        ptz_helper_self_test()
        contract_inventory_self_test()
        contract_capture_self_test()
        fenced_queries_self_test()
        output_sources_self_test()
        return
    if not args.host or args.output is None:
        parser.error('--host and --output are required')
    if not math.isfinite(args.timeout) or args.timeout <= 0:
        parser.error('--timeout must be a positive number of seconds')
    if args.idle_seconds is not None and args.connection_count is None:
        parser.error('--idle-seconds requires --connection-count')
    if args.ptz_virtual_input is not None and not args.drive_gaps:
        parser.error('--ptz-virtual-input requires --drive-gaps')
    if args.ptz_return_input is not None and args.ptz_virtual_input is None:
        parser.error('--ptz-return-input requires --ptz-virtual-input')
    if args.ptz_helper is not None and args.drive_contracts_config is None:
        parser.error('--ptz-helper requires --drive-contracts-config')
    if args.drive_contracts_config is not None:
        helper = None
        if args.ptz_helper is not None:
            helper = shlex.split(args.ptz_helper)
            if not helper:
                parser.error('--ptz-helper must name a command')
        print(json.dumps(drive_contracts(args.host, args.port, args.output, args.timeout,
                                         args.drive_contracts_config, helper)))
        return
    if args.drive_volume_fades:
        print(json.dumps(drive_volume_fades(args.host, args.port, args.output, args.timeout)))
        return
    if args.drive_gaps:
        print(json.dumps(drive_gaps(args.host, args.port, args.output, args.timeout, args.ptz_virtual_input,
                                    args.ptz_return_input)))
        return
    if args.drive_output_edges:
        print(json.dumps(drive_output_edges(args.host, args.port, args.output, args.timeout, args.streaming_unconfigured)))
        return
    if args.streaming_unconfigured:
        parser.error('--streaming-unconfigured requires --drive-output-edges')
    if args.drive_fenced_queries:
        print(json.dumps(drive_fenced_queries(args.host, args.port, args.output, args.timeout)))
        return
    if args.drive_output_sources:
        print(json.dumps(drive_output_sources(args.host, args.port, args.output, args.timeout)))
        return
    if args.connection_count is not None:
        print(json.dumps(observe_connections(args.host, args.port, args.output, args.timeout, args.connection_count, args.idle_seconds or 0)))
        return
    if args.drive_project_directory is not None:
        print(json.dumps(drive_project(args.host, args.port, args.output, args.timeout, args.drive_project_directory)))
        return
    if args.drive_fixture_config is not None:
        print(json.dumps(drive_fixture(args.host, args.port, args.output, args.timeout, args.drive_fixture_config)))
        return
    if args.fixture_config is not None:
        print(json.dumps(fixture_inventory(args.host, args.port, args.output, args.timeout, args.fixture_config)))
        return
    operation = drive_cut_interrupt if args.drive_cut_interrupt else edge_queries if args.edge_queries else drive_catalog if args.drive_catalog else drive_events if args.drive_events else drive if args.drive else capture
    result = operation(args.host, args.port, args.output, args.timeout)
    print(json.dumps(result))


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, ET.ParseError) as error:
        if isinstance(error, RestoreFailed):
            # Earlier errors first, so the last stderr line is the restore verdict.
            earlier, seen, cause = [], {id(error)}, error.__cause__ or error.__context__
            while cause is not None and id(cause) not in seen:
                seen.add(id(cause))
                earlier.append(cause)
                cause = cause.__cause__ or cause.__context__
            for cause in reversed(earlier):
                print(f'vMix capture error: {cause!r}', file=sys.stderr)
        print(f'vMix capture failed: {error}', file=sys.stderr)
        sys.exit(1)
