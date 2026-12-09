//! A small upload-only Vulkan backend for the chat overlay. OpenVR specifies
//! the device/extensions and consumes images in TRANSFER_SRC_OPTIMAL.
use ash::{vk, vk::Handle};
use std::{
    ffi::{CStr, CString},
    io,
    mem::ManuallyDrop,
    ptr, thread,
    time::Duration,
};

const FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;
const FENCE_NS: u64 = 100_000_000;

#[repr(C)]
pub struct Texture {
    image: u64,
    device: u64,
    physical: u64,
    instance: u64,
    queue: u64,
    family: u32,
    width: u32,
    height: u32,
    format: u32,
}

pub struct Gpu {
    // Vulkan function table lives as long as the loader library does.
    entry: ManuallyDrop<ash::Entry>,
    instance: ash::Instance,
    physical: vk::PhysicalDevice,
    device: Option<ash::Device>,
    family: u32,
    queue: vk::Queue,
    memory: vk::PhysicalDeviceMemoryProperties,
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    upload: Option<Upload>,
    // A timed-out queue is not safe to release while SteamVR still uses it.
    pending: bool,
}

#[derive(Default)]
struct Upload {
    width: u32,
    height: u32,
    staging: vk::Buffer,
    staging_mem: vk::DeviceMemory,
    mapped: *mut u8,
    images: [(vk::Image, vk::DeviceMemory, bool); 2],
    next: usize,
}

fn vk_err(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

impl Gpu {
    pub fn open(
        mut extensions: impl FnMut(u64) -> io::Result<Vec<CString>>,
        output: impl FnOnce(u64) -> u64,
    ) -> io::Result<Self> {
        // All Vulkan handles are owned here. OpenVR supplies a physical device
        // belonging to our instance. No rendering calls happen off-thread.
        unsafe {
            let entry = ash::Entry::load().map_err(vk_err)?;
            let names = extensions(0)?;
            let names: Vec<_> = names.iter().map(|name| name.as_ptr()).collect();
            let app = vk::ApplicationInfo::default()
                .application_name(c"Twitch Chat")
                .api_version(vk::API_VERSION_1_0);
            let info = vk::InstanceCreateInfo::default()
                .application_info(&app)
                .enabled_extension_names(&names);
            let instance = entry.create_instance(&info, None).map_err(vk_err)?;
            let mut gpu = Self {
                entry: ManuallyDrop::new(entry),
                instance,
                physical: vk::PhysicalDevice::null(),
                device: None,
                family: 0,
                queue: vk::Queue::null(),
                memory: Default::default(),
                pool: vk::CommandPool::null(),
                cmd: vk::CommandBuffer::null(),
                fence: vk::Fence::null(),
                upload: None,
                pending: false,
            };
            let physical = vk::PhysicalDevice::from_raw(output(gpu.instance.handle().as_raw()));
            if physical == vk::PhysicalDevice::null()
                || !gpu
                    .instance
                    .enumerate_physical_devices()
                    .map_err(vk_err)?
                    .contains(&physical)
            {
                return Err(io::Error::other(
                    "SteamVR did not return a Vulkan output device",
                ));
            }
            gpu.physical = physical;
            gpu.memory = gpu.instance.get_physical_device_memory_properties(physical);
            gpu.family = gpu
                .instance
                .get_physical_device_queue_family_properties(physical)
                .iter()
                .position(|p| p.queue_count > 0 && p.queue_flags.contains(vk::QueueFlags::GRAPHICS))
                .ok_or_else(|| io::Error::other("Vulkan output device has no graphics queue"))?
                as u32;
            let names = extensions(physical.as_raw())?;
            let names: Vec<_> = names.iter().map(|name| name.as_ptr()).collect();
            let queue_info = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(gpu.family)
                .queue_priorities(&[1.0])];
            let info = vk::DeviceCreateInfo::default()
                .enabled_extension_names(&names)
                .queue_create_infos(&queue_info);
            gpu.device = Some(
                gpu.instance
                    .create_device(physical, &info, None)
                    .map_err(vk_err)?,
            );
            let device = gpu.device.as_ref().unwrap();
            gpu.queue = device.get_device_queue(gpu.family, 0);
            let pool_info = vk::CommandPoolCreateInfo::default()
                .queue_family_index(gpu.family)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
            gpu.pool = device
                .create_command_pool(&pool_info, None)
                .map_err(vk_err)?;
            let cmd = vk::CommandBufferAllocateInfo::default()
                .command_pool(gpu.pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(1);
            gpu.cmd = device.allocate_command_buffers(&cmd).map_err(vk_err)?[0];
            gpu.fence = device
                .create_fence(&vk::FenceCreateInfo::default(), None)
                .map_err(vk_err)?;
            Ok(gpu)
        }
    }

    pub fn needs_resize(&self, width: u32, height: u32) -> bool {
        self.upload
            .as_ref()
            .is_some_and(|p| (p.width, p.height) != (width, height))
    }

    // The caller clears the submitted overlay texture first. SteamVR has no
    // overlay-release fence; retire it for several compositor frames before freeing.
    pub fn retire(&mut self) -> io::Result<()> {
        thread::sleep(Duration::from_millis(50));
        self.drain_queue().map_err(vk_err)?;
        if let Some(upload) = self.upload.take() {
            unsafe { upload.destroy(self.device.as_ref().unwrap()) };
        }
        Ok(())
    }

    fn drain_queue(&mut self) -> Result<(), vk::Result> {
        let device = self.device.as_ref().unwrap();
        // Unlike vkDeviceWaitIdle, a trailing queue fence has a bounded wait.
        // It covers copies OpenVR may have submitted to the shared queue.
        unsafe {
            if self.pending {
                device.wait_for_fences(&[self.fence], true, FENCE_NS)?;
                self.pending = false;
            }
            device.reset_fences(&[self.fence])?;
            device.queue_submit(self.queue, &[], self.fence)?;
            self.pending = true;
            device.wait_for_fences(&[self.fence], true, FENCE_NS)?;
            self.pending = false;
        }
        Ok(())
    }

    fn alloc(
        &self,
        req: vk::MemoryRequirements,
        flags: vk::MemoryPropertyFlags,
    ) -> io::Result<vk::DeviceMemory> {
        let idx = self
            .memory
            .memory_types_as_slice()
            .iter()
            .enumerate()
            .find(|(idx, ty)| {
                req.memory_type_bits & (1 << idx) != 0 && ty.property_flags.contains(flags)
            })
            .ok_or_else(|| io::Error::other("required Vulkan memory type is unavailable"))?
            .0 as u32;
        let info = vk::MemoryAllocateInfo::default()
            .allocation_size(req.size)
            .memory_type_index(idx);
        unsafe {
            self.device
                .as_ref()
                .unwrap()
                .allocate_memory(&info, None)
                .map_err(vk_err)
        }
    }

    fn create_upload(&self, width: u32, height: u32) -> io::Result<Upload> {
        let mut upload = Upload {
            width,
            height,
            ..Upload::default()
        };
        let device = self.device.as_ref().unwrap();
        let result = (|| unsafe {
            let size = u64::from(width) * u64::from(height) * 4;
            let staging = vk::BufferCreateInfo::default()
                .size(size)
                .usage(vk::BufferUsageFlags::TRANSFER_SRC);
            upload.staging = device.create_buffer(&staging, None).map_err(vk_err)?;
            upload.staging_mem = self.alloc(
                device.get_buffer_memory_requirements(upload.staging),
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )?;
            device
                .bind_buffer_memory(upload.staging, upload.staging_mem, 0)
                .map_err(vk_err)?;
            upload.mapped = device
                .map_memory(upload.staging_mem, 0, size, vk::MemoryMapFlags::empty())
                .map_err(vk_err)?
                .cast();
            let info = vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(FORMAT)
                .extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .usage(
                    vk::ImageUsageFlags::TRANSFER_SRC
                        | vk::ImageUsageFlags::TRANSFER_DST
                        | vk::ImageUsageFlags::SAMPLED,
                );
            for (image, mem, _) in &mut upload.images {
                *image = device.create_image(&info, None).map_err(vk_err)?;
                *mem = self.alloc(
                    device.get_image_memory_requirements(*image),
                    vk::MemoryPropertyFlags::DEVICE_LOCAL,
                )?;
                device.bind_image_memory(*image, *mem, 0).map_err(vk_err)?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            unsafe { upload.destroy(device) };
            return Err(error);
        }
        Ok(upload)
    }

    pub fn upload(&mut self, width: u32, height: u32, rgba: &[u8]) -> io::Result<Texture> {
        if self.pending
            || self.needs_resize(width, height)
            || rgba.len() != width as usize * height as usize * 4
        {
            return Err(io::Error::other("Vulkan upload is not ready"));
        }
        if self.upload.is_none() {
            self.upload = Some(self.create_upload(width, height)?);
        }
        let upload = self.upload.as_mut().unwrap();
        let device = self.device.as_ref().unwrap();
        let (image, _, used) = &mut upload.images[upload.next];
        let image = *image;
        let layers = vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .layer_count(1);
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        let barrier = vk::ImageMemoryBarrier::default()
            .subresource_range(range)
            .image(image)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED);
        let write = barrier
            .old_layout(if *used {
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL
            } else {
                vk::ImageLayout::UNDEFINED
            })
            .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .src_access_mask(if *used {
                vk::AccessFlags::TRANSFER_READ
            } else {
                vk::AccessFlags::empty()
            })
            .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE);
        let read = barrier
            .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::TRANSFER_READ | vk::AccessFlags::SHADER_READ);
        unsafe {
            ptr::copy_nonoverlapping(rgba.as_ptr(), upload.mapped, rgba.len());
            device
                .reset_command_buffer(self.cmd, vk::CommandBufferResetFlags::empty())
                .map_err(vk_err)?;
            device
                .begin_command_buffer(
                    self.cmd,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .map_err(vk_err)?;
            device.cmd_pipeline_barrier(
                self.cmd,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[write],
            );
            let copy = vk::BufferImageCopy::default()
                .image_subresource(layers)
                .image_extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                });
            device.cmd_copy_buffer_to_image(
                self.cmd,
                upload.staging,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[copy],
            );
            device.cmd_pipeline_barrier(
                self.cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[read],
            );
            device.end_command_buffer(self.cmd).map_err(vk_err)?;
            device.reset_fences(&[self.fence]).map_err(vk_err)?;
            let cmds = [self.cmd];
            device
                .queue_submit(
                    self.queue,
                    &[vk::SubmitInfo::default().command_buffers(&cmds)],
                    self.fence,
                )
                .map_err(vk_err)?;
            self.pending = true;
            device
                .wait_for_fences(&[self.fence], true, FENCE_NS)
                .map_err(vk_err)?;
            self.pending = false;
        }
        *used = true;
        upload.next = (upload.next + 1) % upload.images.len();
        Ok(Texture {
            image: image.as_raw(),
            device: device.handle().as_raw(),
            physical: self.physical.as_raw(),
            instance: self.instance.handle().as_raw(),
            queue: self.queue.as_raw(),
            family: self.family,
            width,
            height,
            format: FORMAT.as_raw() as u32,
        })
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        // The owner has shut down its OpenVR connection by now. If a GPU hang
        // still hasn't cleared, don't destroy in-flight allocations; this CLI's
        // process exit will reclaim them instead of waiting indefinitely.
        if self.fence != vk::Fence::null()
            && let Err(error) = self.drain_queue()
            && error != vk::Result::ERROR_DEVICE_LOST
        {
            // Keep the Vulkan loader mapped as well as the still-busy device.
            eprintln!("Vulkan queue did not retire before shutdown: {error}");
            return;
        }
        unsafe {
            if let Some(device) = &self.device {
                if let Some(upload) = self.upload.take() {
                    upload.destroy(device);
                }
                if self.fence != vk::Fence::null() {
                    device.destroy_fence(self.fence, None);
                }
                if self.pool != vk::CommandPool::null() {
                    device.destroy_command_pool(self.pool, None);
                }
                device.destroy_device(None);
            }
            self.instance.destroy_instance(None);
            ManuallyDrop::drop(&mut self.entry);
        }
    }
}

impl Upload {
    unsafe fn destroy(self, device: &ash::Device) {
        unsafe {
            if !self.mapped.is_null() {
                device.unmap_memory(self.staging_mem);
            }
            device.destroy_buffer(self.staging, None);
            device.free_memory(self.staging_mem, None);
            for (image, mem, _) in self.images {
                device.destroy_image(image, None);
                device.free_memory(mem, None);
            }
        }
    }
}

pub fn parse_extensions(data: &[u8]) -> io::Result<Vec<CString>> {
    let text = CStr::from_bytes_until_nul(data)
        .map_err(vk_err)?
        .to_str()
        .map_err(vk_err)?;
    text.split_ascii_whitespace()
        .map(|name| CString::new(name).map_err(vk_err))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_lists_are_c_strings() {
        let names = parse_extensions(b"VK_A VK_B\0").unwrap();
        assert_eq!(names[0].to_bytes(), b"VK_A");
        assert_eq!(names[1].to_bytes(), b"VK_B");
        assert!(parse_extensions(b"unterminated").is_err());
    }

    #[test]
    #[ignore = "requires a Vulkan ICD such as lavapipe; no headset needed"]
    fn upload_ring_and_resize() {
        let entry = unsafe { ash::Entry::load().unwrap() };
        let mut gpu = Gpu::open(
            |_| Ok(Vec::new()),
            |raw| unsafe {
                let instance = ash::Instance::load(entry.static_fn(), vk::Instance::from_raw(raw));
                instance.enumerate_physical_devices().unwrap()[0].as_raw()
            },
        )
        .unwrap();
        let first = gpu.upload(512, 252, &vec![100; 512 * 252 * 4]).unwrap();
        let second = gpu.upload(512, 252, &vec![125; 512 * 252 * 4]).unwrap();
        let third = gpu.upload(512, 252, &vec![50; 512 * 252 * 4]).unwrap();
        assert_ne!(first.image, second.image);
        assert_eq!(first.image, third.image);
        assert!(gpu.needs_resize(512, 462));
        gpu.retire().unwrap();
        let larger = gpu.upload(512, 462, &vec![255; 512 * 462 * 4]).unwrap();
        assert_eq!(larger.height, 462);
    }
}
