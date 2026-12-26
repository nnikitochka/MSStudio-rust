//! One portable WGPU device for a batch; per-scene textures are released.
use eframe::{egui, egui_wgpu, wgpu};
use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: egui_wgpu::Renderer,
    textures: HashSet<egui::TextureId>,
    pub backend: String,
    pub adapter: String,
    pub driver: String,
}

impl Renderer {
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
    pub fn new() -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .map_err(|e| e.to_string())?;
        let info = adapter.get_info();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .map_err(|e| e.to_string())?;
        let renderer =
            egui_wgpu::Renderer::new(&device, Self::FORMAT, egui_wgpu::RendererOptions::default());
        Ok(Self {
            device,
            queue,
            renderer,
            textures: HashSet::new(),
            backend: format!("{:?}", info.backend),
            adapter: info.name,
            driver: info.driver_info,
        })
    }
    pub fn signature(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(include_bytes!("../../../../assets/fonts/Inter-Regular.ttf"));
        hash.update(include_bytes!("../../../../assets/fonts/Inter-Bold.ttf"));
        hash.update(include_bytes!(
            "../../../../assets/fonts/JetBrainsMonoNL-Regular.ttf"
        ));
        hash.update(include_bytes!(
            "../../../../assets/fonts/JetBrainsMono-Bold.ttf"
        ));
        let font_hash = hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        format!(
            "{}|{}|{}|{}|{}",
            std::env::consts::OS,
            self.backend,
            self.adapter,
            self.driver,
            font_hash
        )
    }

    pub fn upload(&mut self, delta: &egui::TexturesDelta) {
        for (id, deltas) in &delta.set {
            for delta in deltas {
                self.renderer
                    .update_texture(&self.device, &self.queue, *id, delta);
            }
            self.textures.insert(*id);
        }
    }
    pub fn finish_frame(&mut self, delta: &egui::TexturesDelta) {
        for id in &delta.free {
            self.renderer.free_texture(id);
            self.textures.remove(id);
        }
    }
    pub fn reset(&mut self) {
        for id in self.textures.drain() {
            self.renderer.free_texture(&id);
        }
    }
    pub fn capture(
        &mut self,
        ctx: &egui::Context,
        output: egui::FullOutput,
        size: [u32; 2],
        path: &Path,
    ) -> Result<(), String> {
        let desc = egui_wgpu::ScreenDescriptor {
            size_in_pixels: size,
            pixels_per_point: output.pixels_per_point,
        };
        let paint = ctx.tessellate(output.shapes, output.pixels_per_point);
        let extent = wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ui lab snapshot"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: Self::FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let row = (extent.width * 4).div_ceil(256) * 256;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("snapshot readback"),
            size: u64::from(row) * u64::from(extent.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let view = target.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let commands =
            self.renderer
                .update_buffers(&self.device, &self.queue, &mut encoder, &paint, &desc);
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("snapshot"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.07,
                            g: 0.07,
                            b: 0.08,
                            a: 1.,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            self.renderer
                .render(&mut pass.forget_lifetime(), &paint, &desc);
        }
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            extent,
        );
        let submission = self
            .queue
            .submit(commands.into_iter().chain([encoder.finish()]));
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(Duration::from_secs(15)),
            })
            .map_err(|e| e.to_string())?;
        rx.recv_timeout(Duration::from_secs(15))
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let mapped = buffer
            .slice(..)
            .get_mapped_range()
            .map_err(|e| e.to_string())?;
        let mut pixels = Vec::with_capacity((extent.width * extent.height * 4) as usize);
        for line in mapped.chunks_exact(row as usize) {
            pixels.extend_from_slice(&line[..extent.width as usize * 4]);
        }
        image::save_buffer(
            path,
            &pixels,
            extent.width,
            extent.height,
            image::ColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;
        drop(mapped);
        buffer.unmap();
        self.finish_frame(&output.textures_delta);
        Ok(())
    }
}
