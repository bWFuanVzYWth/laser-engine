use crate::{
    Error, Result,
    gpu::{Buffer, Gpu},
};
use ash::vk;

/// 一次队列提交的准备工作。上传命令先于构建命令，绘制命令最后执行。
/// 所有暂存资源在该次提交的 fence 完成后统一释放。
#[derive(Default)]
pub(crate) struct Submission {
    failed: bool,
    preparing: bool,
    recorded: u64,
    scratch: Option<Buffer>,
    builds: Option<vk::CommandBuffer>,
    uploads: Vec<(vk::Buffer, vk::Buffer, vk::BufferCopy)>,
    pages: Vec<UploadPage>,
    page: usize,
    resources: Vec<Retirement>,
    spares: Spares,
    commands: Vec<vk::CommandBuffer>,
}

type Retirement = Box<dyn FnOnce(&mut Spares) + Send>;

/// 每个提交槽独占，只有栅栏完成后才回收到这里。仅复用设备本地、用途相同的完整缓冲。
/// 限制总容量和扫描长度，避免首次整图载入撑大常驻缓存。
#[derive(Default)]
pub(crate) struct Spares {
    buffers: Vec<Buffer>,
    bytes: u64,
}

impl Spares {
    pub(crate) fn put(&mut self, b: Buffer) {
        if b.capacity > 4 << 20 {
            return;
        }
        if self.buffers.len() >= 96 || self.bytes + b.capacity > 32 << 20 {
            self.bytes -= self.buffers.remove(0).capacity;
            if self.bytes + b.capacity > 32 << 20 {
                return;
            }
        }
        self.bytes += b.capacity;
        self.buffers.push(b);
    }

    fn take(&mut self, size: u64, usage: vk::BufferUsageFlags) -> Option<Buffer> {
        let i = self
            .buffers
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                b.usage == usage && (size..=size.saturating_mul(2)).contains(&b.capacity)
            })
            .min_by_key(|(_, b)| b.capacity)?
            .0;
        let mut b = self.buffers.swap_remove(i);
        self.bytes -= b.capacity;
        b.size = size;
        Some(b)
    }
}

const PAGE_BYTES: u64 = 4 << 20;
// 每个 fence 所属的页池只保留有限的高水位，超大的一次性上传随该提交释放。
const RETAINED_BYTES: u64 = 64 << 20;

struct UploadPage {
    buffer: Buffer,
    address: u64,
    mapped: std::ptr::NonNull<u8>,
    used: usize,
}

// SAFETY: 映射属于该页独占的 VkDeviceMemory。移动页不会移动映射，
// CPU 写入需要独占访问，提交期间的页只由在途帧持有。
unsafe impl Send for UploadPage {}

/// 地址和缓冲区由本次提交的上传页持有，直到帧 fence 完成。
pub(crate) struct Input {
    pub(crate) raw: vk::Buffer,
    pub(crate) offset: u64,
    address: u64,
}
impl Input {
    pub(crate) fn address(&self) -> u64 {
        self.address
    }
}

impl Submission {
    pub(crate) fn has_work(&self) -> bool {
        self.builds.is_some()
            || !self.commands.is_empty()
            || !self.uploads.is_empty()
            || !self.resources.is_empty()
    }

    pub(crate) fn finish(&mut self, gpu: &Gpu) -> Result<()> {
        if !self.uploads.is_empty() {
            let cmd = begin(gpu)?;
            self.commands.insert(0, cmd);
            unsafe {
                for (src, dst, region) in &self.uploads {
                    gpu.device
                        .cmd_copy_buffer(cmd, *src, *dst, std::slice::from_ref(region));
                }
                gpu.device.cmd_pipeline_barrier(
                    cmd,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::DependencyFlags::empty(),
                    &[vk::MemoryBarrier::default()
                        .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                        .dst_access_mask(vk::AccessFlags::MEMORY_READ)],
                    &[],
                    &[],
                );
            }
        }
        if let Some(cmd) = self.builds.take() {
            self.commands.push(cmd);
        }

        self.uploads.clear();
        for &cmd in &self.commands {
            unsafe {
                gpu.device.end_command_buffer(cmd)?;
            }
        }
        Ok(())
    }

    pub(crate) fn recycle(&mut self, gpu: &Gpu) {
        if let Some(cmd) = self.builds.take() {
            self.commands.push(cmd);
        }
        if !self.commands.is_empty() {
            unsafe {
                gpu.device.free_command_buffers(gpu.pool, &self.commands);
            }
        }
        self.failed = false;
        self.commands.clear();
        for release in self.resources.drain(..) {
            release(&mut self.spares);
        }
        let mut budget = RETAINED_BYTES;
        self.pages.retain_mut(|page| {
            if page.buffer.size > budget {
                return false;
            }
            budget -= page.buffer.size;
            page.used = 0;
            true
        });
        self.page = 0;
        self.uploads.clear();
    }
}

fn begin(gpu: &Gpu) -> Result<vk::CommandBuffer> {
    let cmd = gpu.commands()?;
    unsafe {
        if let Err(e) = gpu.device.begin_command_buffer(
            cmd,
            &vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
        ) {
            gpu.device.free_command_buffers(gpu.pool, &[cmd]);
            return Err(e.into());
        }
    }
    Ok(cmd)
}

/// 只在最外层可失败的资源操作划出边界。失败可丢弃该操作的命令和上传，
/// 此前的候选几何及已发布场景仍可在同一帧提交。
pub(crate) struct Checkpoint {
    prior: Option<vk::CommandBuffer>,
    append: bool,
    recorded: u64,
    uploads: usize,
    page: usize,
    offset: usize,
}

impl Gpu {
    pub(crate) fn checkpoint(&mut self, append: bool) -> Result<Option<Checkpoint>> {
        let batch = &mut self.pending;
        if batch.failed {
            return Err(Error::InvalidInput("failed queue submission"));
        }
        if batch.preparing {
            return Ok(None);
        }
        batch.preparing = true;
        Ok(Some(Checkpoint {
            prior: if append { None } else { batch.builds.take() },
            append,
            recorded: batch.recorded,
            uploads: batch.uploads.len(),
            page: batch.page,
            offset: batch.pages.get(batch.page).map_or(0, |p| p.used),
        }))
    }

    pub(crate) fn end_preparation(&mut self, checkpoint: Checkpoint, success: bool) {
        let batch = &mut self.pending;
        batch.preparing = false;
        if success {
            if checkpoint.append {
                return;
            }
            if batch.builds.is_none() {
                batch.builds = checkpoint.prior;
            } else if let Some(cmd) = checkpoint.prior {
                batch.commands.push(cmd);
            }
        } else {
            if checkpoint.append {
                // 单次录制路径在记录之前完成全部可失败步骤。异常展开时禁止提交残缺命令。
                batch.failed |= batch.recorded != checkpoint.recorded;
            } else {
                if let Some(cmd) = batch.builds.take() {
                    unsafe {
                        self.device.free_command_buffers(self.pool, &[cmd]);
                    }
                }
                batch.builds = checkpoint.prior;
            }
            batch.uploads.truncate(checkpoint.uploads);
            if let Some((first, rest)) = batch.pages[checkpoint.page..].split_first_mut() {
                first.used = checkpoint.offset;
                for page in rest {
                    page.used = 0;
                }
            }
            batch.page = checkpoint.page;
        }
    }

    /// 在同一队列调用中提交上传、构建和可选的绘制或读回命令，共用一个 fence。
    pub(crate) fn submit_commands(
        &mut self,
        previous: &mut Submission,
        tail: Option<vk::CommandBuffer>,
        fence: vk::Fence,
        semaphores: Option<(vk::Semaphore, vk::Semaphore)>,
    ) -> Result<()> {
        if self.pending.failed {
            return Err(Error::InvalidInput("failed frame preparation"));
        }
        let mut pending = std::mem::take(&mut self.pending);
        let result = (|| {
            pending.finish(self)?;
            pending.commands.extend(tail);
            let commands = &pending.commands;
            let waits = semaphores.map(|v| v.0);
            let signals = semaphores.map(|v| v.1);
            let stages = [vk::PipelineStageFlags::TRANSFER];
            let mut info = vk::SubmitInfo::default().command_buffers(commands);
            if semaphores.is_some() {
                info = info
                    .wait_semaphores(waits.as_slice())
                    .wait_dst_stage_mask(&stages)
                    .signal_semaphores(signals.as_slice());
            }
            unsafe {
                self.device.reset_fences(&[fence])?;
                self.device.queue_submit(self.queue, &[info], fence)?;
            }
            Ok(())
        })();
        if tail.is_some() && pending.commands.last().copied() == tail {
            pending.commands.pop();
        }
        if result.is_ok() {
            std::mem::swap(&mut pending, previous);
        } else {
            pending.failed = true;
        }
        self.pending = pending;
        result
    }

    pub(crate) fn as_scratch(&mut self, bytes: u64) -> Result<u64> {
        let alignment = self.scratch_alignment;
        let size = bytes + alignment;
        if let Some(scratch) = self.pending.scratch.as_ref()
            && scratch.size >= size
        {
            return Ok(scratch.address().next_multiple_of(alignment));
        }
        let scratch = Buffer::new(
            self,
            size.next_multiple_of(1 << 20),
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            false,
        )?;
        let address = scratch.address().next_multiple_of(alignment);
        if let Some(old) = self.pending.scratch.replace(scratch) {
            self.retire(old);
        }
        Ok(address)
    }

    pub(crate) fn record(&mut self, f: impl FnOnce(&Gpu, vk::CommandBuffer)) -> Result<()> {
        let batch = &self.pending;
        if batch.failed {
            return Err(Error::InvalidInput("failed frame preparation"));
        }
        let cmd = match batch.builds {
            Some(cmd) => cmd,
            None => {
                let cmd = begin(self)?;
                self.pending.builds = Some(cmd);
                cmd
            }
        };
        let batch = &mut self.pending;
        batch.recorded = batch.recorded.wrapping_add(1);
        f(self, cmd);
        Ok(())
    }

    pub(crate) fn retire<T: Send + 'static>(&mut self, value: T) {
        self.after_frame(move |_| drop(value));
    }

    pub(crate) fn after_frame(&mut self, release: impl FnOnce(&mut Spares) + Send + 'static) {
        self.pending.resources.push(Box::new(release));
    }

    pub(crate) fn scene_upload(
        &mut self,
        data: &[u8],
        usage: vk::BufferUsageFlags,
    ) -> Result<Buffer> {
        let buffer = self.scene_buffer(
            data.len() as u64,
            usage | vk::BufferUsageFlags::TRANSFER_DST,
        )?;
        self.stage(&buffer, data)?;
        Ok(buffer)
    }

    pub(crate) fn scene_buffer(
        &mut self,
        size: u64,
        usage: vk::BufferUsageFlags,
    ) -> Result<Buffer> {
        if let Some(b) = self.pending.spares.take(size, usage) {
            return Ok(b);
        }
        let capacity = match size {
            1..=16384 => size.next_power_of_two(),
            16385..=4194304 => size.next_multiple_of(16384),
            _ => size,
        };
        let mut b = Buffer::new(self, capacity, usage, false)?;
        b.size = size;
        Ok(b)
    }

    pub(crate) fn input(&mut self, bytes: &[u8], alignment: u64) -> Result<Input> {
        self.input_parts(&[bytes], alignment)
    }

    /// 多段紧凑输入直接写入同一上传页。仅首地址对齐，段间无填充。
    pub(crate) fn input_parts(&mut self, parts: &[&[u8]], alignment: u64) -> Result<Input> {
        if self.pending.failed {
            return Err(Error::InvalidInput("failed frame preparation"));
        }
        let len = parts
            .iter()
            .try_fold(0usize, |n, b| n.checked_add(b.len()))
            .ok_or(Error::InvalidInput("input size overflow"))?;
        let bytes_needed = len as u64;
        loop {
            let cursor = self.pending.page;
            // 已写入的前缀属于当前命令。只调整空闲后缀，失败时仍可按 checkpoint 回卷。
            if self
                .pending
                .pages
                .get(cursor)
                .is_none_or(|page| page.used == 0)
            {
                let size = (bytes_needed + alignment - 1)
                    .next_multiple_of(PAGE_BYTES)
                    .max(PAGE_BYTES);
                let free = self.pending.pages[cursor..]
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| {
                        (p.address.next_multiple_of(alignment) - p.address) + bytes_needed
                            <= p.buffer.size
                    })
                    .min_by_key(|(_, p)| p.buffer.size)
                    .map(|(i, _)| i + cursor);
                if let Some(free) = free {
                    self.pending.pages.swap(cursor, free);
                } else {
                    let mut usage = vk::BufferUsageFlags::TRANSFER_SRC
                        | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
                        | vk::BufferUsageFlags::STORAGE_BUFFER
                        | vk::BufferUsageFlags::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR;
                    if self.micromap_limits.is_some() {
                        usage |= vk::BufferUsageFlags::MICROMAP_BUILD_INPUT_READ_ONLY_EXT;
                    }
                    let buffer = Buffer::new(self, size, usage, true)?;
                    let mapped = buffer.map_upload()?;
                    self.pending.pages.insert(
                        cursor,
                        UploadPage {
                            address: buffer.address(),
                            buffer,
                            used: 0,
                            mapped,
                        },
                    );
                }
            }
            let page = &mut self.pending.pages[self.pending.page];
            let address = (page.address + page.used as u64).next_multiple_of(alignment);
            let offset = address - page.address;
            if offset + bytes_needed <= page.buffer.size {
                // 该页独占且为 HOST_COHERENT，fence 完成后才会再次从页首写入。
                let mut end = offset as usize;
                for bytes in parts {
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            bytes.as_ptr(),
                            page.mapped.as_ptr().add(end),
                            bytes.len(),
                        );
                    }
                    end += bytes.len();
                }
                page.used = end;
                return Ok(Input {
                    raw: page.buffer.raw,
                    offset,
                    address,
                });
            }
            self.pending.page += 1;
        }
    }

    pub(crate) fn stage(&mut self, destination: &Buffer, bytes: &[u8]) -> Result<()> {
        if bytes.len() as u64 != destination.size {
            return Err(Error::InvalidInput("device upload size mismatch"));
        }
        let src = self.input(bytes, 4)?;
        let batch = &mut self.pending;
        batch.uploads.push((
            src.raw,
            destination.raw,
            vk::BufferCopy::default()
                .src_offset(src.offset)
                .size(bytes.len() as u64),
        ));
        Ok(())
    }
}
