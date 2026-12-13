//! Serve vMix switchers over MCP stdio or local Streamable HTTP.

use std::{env, error::Error, io::Write as _, process::ExitCode};

use grafton_vmix::{
    Backoff, Client, Endpoint,
    mcp::{Access, VmixServer},
};
use rmcp::{
    ServiceExt,
    service::{QuitReason, ServerInitializeError},
    transport,
};

const NAME: &str = "grafton-vmix-mcp";
const HELP: &str = "\
grafton-vmix-mcp — control vMix switchers over MCP

Usage: grafton-vmix-mcp [--simulate | --endpoint HOST[:PORT] | --switcher NAME=HOST[:PORT]...]
                        [--listen IP:PORT] [--read-only] [--no-raw] [--confirm] [--skill]

Options:
  --simulate           Start a private simulator named simulator (requires sim).
                       Ignores VMIX_ENDPOINT and stops when the MCP server exits.
  --endpoint ADDRESS   vMix TCP endpoint, e.g. studio:8099 or [::1]:8099.
                       Defaults to VMIX_ENDPOINT or 127.0.0.1:8099.
  --switcher NAME=ADDR Repeat for named switchers. Example:
                       --switcher main=studio:8099 --switcher backup=standby:8099
                       Replaces VMIX_ENDPOINT. Cannot be combined with --endpoint.
  --listen IP:PORT     Serve Streamable HTTP at /mcp on loopback instead of stdio.
                       Example: --listen 127.0.0.1:9000 (requires mcp-http).
  --read-only          Offer only observation tools and workflows.
  --skill              Publish a vMix production workflow as an MCP skill.
  --confirm            Require MCP form confirmation for each write.
  --no-raw             Omit the arbitrary vmix_function shortcut tool.
  -h, --help           Print this help.
  -V, --version        Print the version.

Full control is enabled by default. Use a trusted MCP host and vMix network.
The server reconnects in the background. Stdio reserves stdout for MCP and
stops on EOF. HTTP prints its URL and stops on Ctrl+C. HTTP has no authentication.
";

enum Transport {
    Stdio,
    #[cfg(feature = "mcp-http")]
    Http(std::net::SocketAddr),
}

impl Transport {
    #[cfg(feature = "mcp-http")]
    fn http(address: &str) -> Result<Self, String> {
        let address = address
            .parse::<std::net::SocketAddr>()
            .map_err(|_| "--listen requires a loopback IP:PORT, e.g. 127.0.0.1:9000".to_owned())?;
        if !address.ip().is_loopback() {
            return Err("The standalone HTTP server has no authentication. Use a loopback address such as 127.0.0.1:9000.".into());
        }
        Ok(Self::Http(address))
    }

    #[cfg(not(feature = "mcp-http"))]
    fn http(_: &str) -> Result<Self, String> {
        Err("Rebuild with --features mcp-http to use --listen.".into())
    }

    async fn serve(self, server: VmixServer) -> Result<(), Box<dyn Error>> {
        match self {
            Self::Stdio => {
                let running = match server.serve(transport::stdio_pipes()).await {
                    Ok(running) => running,
                    Err(ServerInitializeError::ConnectionClosed(_)) => return Ok(()),
                    Err(error) => return Err(error.into()),
                };
                if let QuitReason::JoinError(error) = running.waiting().await? {
                    return Err(error.into());
                }
            }
            #[cfg(feature = "mcp-http")]
            Self::Http(address) => {
                let listener = tokio::net::TcpListener::bind(address).await?;
                let address = listener.local_addr()?;
                writeln!(std::io::stdout(), "listening on http://{address}/mcp")?;
                server
                    .serve_local_http(listener, async {
                        let _ = tokio::signal::ctrl_c().await;
                    })
                    .await?;
            }
        }
        Ok(())
    }
}

struct Options {
    server: VmixServer,
    startup: Startup,
    transport: Transport,
}

enum Startup {
    Connect(Vec<(Client, Endpoint)>),
    #[cfg(feature = "sim")]
    Simulate(Client),
}

fn configure(
    simulate: bool,
    endpoint: Option<String>,
    named: Vec<(String, String)>,
) -> Result<(VmixServer, Startup), String> {
    if simulate {
        if endpoint.is_some() || !named.is_empty() {
            return Err("--simulate cannot be combined with --endpoint or --switcher".into());
        }
        #[cfg(not(feature = "sim"))]
        return Err("Rebuild with --features mcp,sim to use --simulate.".into());

        #[cfg(feature = "sim")]
        {
            let client = Client::new();
            let server = VmixServer::from_switchers([("simulator", client.clone())])
                .map_err(|error| error.to_string())?;
            return Ok((server, Startup::Simulate(client)));
        }
    }
    let mut connections = Vec::new();
    let mut add = |address: &str| {
        let endpoint =
            Endpoint::parse(address).map_err(|error| format!("invalid vMix endpoint. {error}"))?;
        let client = Client::builder().reconnect(Backoff::default()).build();
        connections.push((client.clone(), endpoint));
        Ok::<_, String>(client)
    };
    let server = if named.is_empty() {
        let address = match endpoint {
            Some(address) => address,
            None => match env::var("VMIX_ENDPOINT") {
                Ok(address) => address,
                Err(env::VarError::NotPresent) => "127.0.0.1:8099".to_owned(),
                Err(env::VarError::NotUnicode(_)) => {
                    return Err("VMIX_ENDPOINT must be valid UTF-8".into());
                }
            },
        };
        VmixServer::new(add(&address)?)
    } else {
        if endpoint.is_some() {
            return Err("choose either --endpoint or named --switcher entries".into());
        }
        let mut clients = Vec::new();
        for (name, address) in named {
            clients.push((name, add(&address)?));
        }
        VmixServer::from_switchers(clients).map_err(|error| error.to_string())?
    };
    Ok((server, Startup::Connect(connections)))
}

enum Request {
    Help,
    Version,
    Serve(Box<Options>),
}

fn parse() -> Result<Request, String> {
    let mut endpoint = None;
    let mut named = Vec::new();
    let mut simulate = false;
    let mut transport = Transport::Stdio;
    let mut read_only = false;
    let mut no_raw = false;
    let mut confirm = false;
    let mut skill = false;
    let mut args = env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let arg = arg.to_str().ok_or("arguments must be valid UTF-8")?;
        match arg {
            "-h" | "--help" => return Ok(Request::Help),
            "-V" | "--version" => return Ok(Request::Version),
            "--simulate" => simulate = true,
            "--read-only" => read_only = true,
            "--skill" => skill = true,
            "--confirm" => confirm = true,
            "--no-raw" => no_raw = true,
            _ => {
                let (flag, value) = match arg.split_once('=') {
                    Some((flag, value)) => (flag, value.to_owned()),
                    None if matches!(arg, "--endpoint" | "--switcher" | "--listen") => {
                        let value = args
                            .next()
                            .ok_or_else(|| format!("{arg} requires an address"))?;
                        (
                            arg,
                            value.into_string().map_err(|_| "invalid address text")?,
                        )
                    }
                    None => return Err(format!("unknown argument {arg}")),
                };
                match flag {
                    "--endpoint" if endpoint.is_none() => endpoint = Some(value),
                    "--endpoint" => {
                        return Err("use --switcher NAME=ADDRESS for multiple switchers".into());
                    }
                    "--switcher" => {
                        let (name, address) = value
                            .split_once('=')
                            .ok_or("--switcher requires NAME=ADDRESS")?;
                        named.push((name.to_owned(), address.to_owned()));
                    }
                    "--listen" => transport = Transport::http(&value)?,
                    _ => return Err(format!("unknown argument {arg}")),
                }
            }
        }
    }
    let (server, startup) = configure(simulate, endpoint, named)?;
    let access = if read_only {
        Access::ReadOnly
    } else if no_raw {
        Access::Typed
    } else {
        Access::Full
    };
    let server = server
        .access(access)
        .workflow_skill(skill)
        .require_confirmation(confirm);
    Ok(Request::Serve(Box::new(Options {
        server,
        startup,
        transport,
    })))
}

async fn serve(options: Options) -> Result<(), Box<dyn Error>> {
    // Discovery and already-online switchers stay available during initial
    // retries. Closing the transport cancels all outstanding attempts.
    let mut attempts = tokio::task::JoinSet::new();
    match options.startup {
        #[cfg(feature = "sim")]
        Startup::Simulate(client) => {
            // Hold the simulator until the transport stops. Connect before
            // the handshake so the very first tool call has a ready switcher.
            let sim = grafton_vmix::sim::SimServer::start().await?;
            client.connect(sim.local_addr()).await?;
            return options.transport.serve(options.server).await;
        }
        Startup::Connect(connections) => {
            for (client, endpoint) in connections {
                attempts.spawn(async move { client.connect(endpoint).await });
            }
        }
    }
    let session = options.transport.serve(options.server);
    tokio::pin!(session);
    loop {
        tokio::select! {
            Some(connected) = attempts.join_next() => { connected??; }
            result = &mut session => return result,
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match parse() {
        Ok(Request::Help) => {
            let _ = write!(std::io::stdout(), "{HELP}");
        }
        Ok(Request::Version) => {
            let _ = writeln!(std::io::stdout(), "{NAME} {}", env!("CARGO_PKG_VERSION"));
        }
        Ok(Request::Serve(options)) => {
            if let Err(error) = serve(*options).await {
                let _ = writeln!(std::io::stderr(), "{NAME}: {error}");
                return ExitCode::FAILURE;
            }
        }
        Err(message) => {
            let _ = writeln!(std::io::stderr(), "{NAME}: {message}\nTry '{NAME} --help'.");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}
