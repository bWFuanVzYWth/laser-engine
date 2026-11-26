fn main() -> Result<(), Box<dyn std::error::Error>> {
    shader_build::compile_module("brdf", &[(shader_math::SHADER_DIR, "math")])
}
