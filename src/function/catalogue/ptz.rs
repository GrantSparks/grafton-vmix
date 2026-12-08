//! PTZ: camera positions stored in PTZ virtual inputs.

use crate::function::{Function, InputRef};

impl Function {
    /// `PTZMoveToVirtualInputPosition`: request a recall of the position
    /// stored in a PTZ virtual input. The resulting camera movement and
    /// Preview state still need verification on a switcher and camera.
    ///
    /// Wire: `FUNCTION PTZMoveToVirtualInputPosition Input=4`
    #[must_use]
    pub fn ptz_move_to_virtual_input_position(input: impl Into<InputRef>) -> Self {
        Self::known("PTZMoveToVirtualInputPosition").param("Input", input.into())
    }
}

#[cfg(test)]
mod tests {
    use super::super::family_tests::assert_wire;
    use super::*;

    #[test]
    fn ptz_move_to_virtual_input_position_line() {
        assert_wire(
            Function::ptz_move_to_virtual_input_position(4),
            "FUNCTION PTZMoveToVirtualInputPosition Input=4\r\n",
        );
    }
}
