#![cfg(all(windows, target_arch = "x86_64"))]
#[path = "../test_support/device.rs"]
mod device;
use streamline::{Hooking, Quality};

#[test]
fn reconstruct_and_reconfigure() -> device::Result<()> {
    let mode = if std::env::var_os("STREAMLINE_TEST_MANUAL").is_some() {
        Hooking::Manual
    } else {
        Hooking::Early
    };
    device::with_device(mode, true, |device, runtime| {
        let output = [1920, 1080];
        assert!(runtime.configure([0, 1080], Quality::Dlaa).is_err());
        let native = runtime.configure(output, Quality::Dlaa)?;
        assert_eq!(native, output);
        device.frames(runtime, native, false, 0)?;
        let scaled = runtime.configure(output, Quality::Quality)?;
        assert!(scaled[0] < output[0] && scaled[1] < output[1]);
        device.frames(runtime, scaled, true, 1)?;
        runtime.close()?;
        runtime.close()?;
        Ok(())
    })
}
