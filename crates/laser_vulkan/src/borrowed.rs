use ash::{vk, vk::Handle};

/// 在宿主独占队列上提交一个空命令缓冲区，等待 fence 后释放本次提交的临时资源。
///
/// # Safety
/// instance、device 和 queue 必须来自同一个存活的 Vulkan 宿主；family 必须匹配队列。
/// 调用线程在整个调用期间独占该队列；宿主继续拥有传入的全部句柄。
pub unsafe fn submit_empty_on_borrowed_queue(
    instance: u64,
    device: u64,
    queue: u64,
    family: u32,
) -> Result<(), vk::Result> {
    if instance == 0 || device == 0 || queue == 0 {
        return Err(vk::Result::ERROR_INITIALIZATION_FAILED);
    }
    unsafe {
        let entry = ash::Entry::load().map_err(|_| vk::Result::ERROR_INITIALIZATION_FAILED)?;
        let instance = ash::Instance::load(entry.static_fn(), vk::Instance::from_raw(instance));
        let device = ash::Device::load(instance.fp_v1_0(), vk::Device::from_raw(device));
        let pool = device.create_command_pool(
            &vk::CommandPoolCreateInfo::default().queue_family_index(family),
            None,
        )?;
        let pool = scopeguard::guard(pool, |p| device.destroy_command_pool(p, None));
        let cmd = device.allocate_command_buffers(
            &vk::CommandBufferAllocateInfo::default()
                .command_pool(*pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(1),
        )?[0];
        device.begin_command_buffer(
            cmd,
            &vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
        )?;
        device.end_command_buffer(cmd)?;
        let fence = device.create_fence(&vk::FenceCreateInfo::default(), None)?;
        let fence = scopeguard::guard(fence, |f| device.destroy_fence(f, None));
        let cmds = [cmd];
        device.queue_submit(
            vk::Queue::from_raw(queue),
            &[vk::SubmitInfo::default().command_buffers(&cmds)],
            *fence,
        )?;
        device.wait_for_fences(&[*fence], true, u64::MAX)
    }
}
