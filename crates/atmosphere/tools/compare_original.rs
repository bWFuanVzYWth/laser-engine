fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let instance = wgpu29::Instance::new(wgpu29::InstanceDescriptor {
        backends: wgpu29::Backends::VULKAN,
        ..wgpu29::InstanceDescriptor::new_without_display_handle()
    });
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu29::RequestAdapterOptions::default()))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu29::DeviceDescriptor {
        required_features: wgpu29::Features::TIMESTAMP_QUERY
            | wgpu29::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS,
        required_limits: adapter.limits(),
        ..Default::default()
    }))?;
    let mut config = sky_realtime::Config::balanced();
    config.compact_rayleigh = false;
    let model = sky_realtime::model::Model::earth()?;
    let mut original = sky_realtime::Renderer::new(
        &device,
        &model,
        &sky_realtime::Wavelengths::optimized_four(),
        0.18,
        config,
    )?;
    original.rebuild(&device, &queue)?;
    let reference = original.export_source(&device, &queue)?;
    let reference_tau = original.export_optical(&device, &queue)?;
    let (ctx, _) = pollster::block_on(laser_compute::Context::headless(
        laser_compute::wgpu::Features::FLOAT32_FILTERABLE,
    ))?;
    let mut engine = atmosphere::gpu::Atmosphere::new(&ctx)?;
    let mut encoder = ctx.encoder();
    engine.initialize(&mut encoder)?;
    ctx.submit_and_wait(encoder)?;
    engine.release_initialization();
    let actual = download_source(&ctx, engine.scattering_fields()[0])?;
    let actual_tau = laser_compute::Image::from_texture(engine.bindings().optical_depth.clone())?
        .download(&ctx)?;
    compare("full source", &reference, &actual);
    compare("optical depth", &reference_tau, &actual_tau);
    Ok(())
}
fn compare(name: &str, reference: &[u8], actual: &[u8]) {
    assert_eq!(reference.len(), actual.len());
    let mut max_absolute = 0f32;
    let mut max_relative = 0f32;
    let mut squared = 0f64;
    let mut base = 0f64;
    let mut different = 0usize;
    for (a, b) in reference.chunks_exact(2).zip(actual.chunks_exact(2)) {
        let a = half::f16::from_le_bytes(a.try_into().unwrap()).to_f32();
        let b = half::f16::from_le_bytes(b.try_into().unwrap()).to_f32();
        assert!(a.is_finite() && b.is_finite());
        let error = (a - b).abs();
        max_absolute = max_absolute.max(error);
        if a.abs() > 1e-4 {
            max_relative = max_relative.max(error / a.abs());
        }
        squared += f64::from(error).powi(2);
        base += f64::from(a).powi(2);
        different += usize::from(a != b);
    }
    println!(
        "{name}: bytes={}, differing={different}, max_abs={max_absolute}, max_rel_above_1e-4={max_relative}, relative_l2={}",
        actual.len(),
        (squared / base).sqrt()
    );
    assert!((squared / base).sqrt() < 0.005);
}

// 三维体积按 z/y/x 读回，重排为原始 height/cone/sun/phase 顺序后逐通道对照。
fn download_source(
    ctx: &laser_compute::Context,
    texture: &laser_compute::wgpu::Texture,
) -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
    let stride = 256u32;
    let size = texture.size();
    assert_eq!(
        [size.width, size.height, size.depth_or_array_layers],
        [20, 48, 1600]
    );
    let buffer = ctx.storage(
        u64::from(stride) * u64::from(size.height) * u64::from(size.depth_or_array_layers),
    )?;
    let mut commands = ctx.encoder();
    commands.copy_texture_to_buffer(
        texture.as_image_copy(),
        laser_compute::wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: laser_compute::wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: Some(size.height),
            },
        },
        size,
    );
    ctx.submit_and_wait(commands)?;
    let data = ctx.download(&buffer)?;
    let mut result = Vec::with_capacity(12_288_000);
    for height in 0..40usize {
        for cone in 0..12usize {
            for sun in 0..160usize {
                for phase in 0..20usize {
                    let offset = ((((sun / 4) * 40 + height) * 48 + (sun % 4) * 12 + cone) * 256)
                        + phase * 8;
                    result.extend_from_slice(&data[offset..offset + 8]);
                }
            }
        }
    }
    Ok(result)
}
