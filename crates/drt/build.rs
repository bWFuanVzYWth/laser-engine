fn main() -> Result<(), Box<dyn std::error::Error>> {
    shader_build::compile_module("drt", &[(color::SHADER_DIR, "color")])
}
