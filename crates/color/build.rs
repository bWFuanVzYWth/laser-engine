fn main() -> Result<(), Box<dyn std::error::Error>> {
    shader_build::configure_native_link();
    shader_build::compile_module("color", &[])?;
    shader_build::compile_module("rgb_spectrum", &[])?;
    shader_build::compile_module("visible_wavelengths", &[])
}
