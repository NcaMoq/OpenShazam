#![deny(unsafe_op_in_unsafe_fn)]

use super::{bgra_buffer_layout, d2d_color};
use windows::Win32::Graphics::Direct2D::{
    Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_SIZE_U},
    ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, D2D1_BITMAP_OPTIONS,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_MAP_OPTIONS_READ,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

/// A same-device offscreen target for the few existing animations that need a
/// pixel snapshot. It keeps rasterization on the Composition GPU device and
/// uses a Direct2D CPU-readable staging bitmap only when a new snapshot is read.
pub(super) struct CompositionRasterTarget {
    pub(super) context: ID2D1DeviceContext,
    readback: ID2D1Bitmap1,
    size: D2D_SIZE_U,
}

impl CompositionRasterTarget {
    pub(super) fn new(
        reference: &ID2D1DeviceContext,
        size: D2D_SIZE_U,
        dpi: u32,
    ) -> windows::core::Result<Self> {
        let size = D2D_SIZE_U {
            width: size.width.max(1),
            height: size.height.max(1),
        };
        let dpi = dpi.max(96) as f32;
        // SAFETY: The reference context belongs to the active Composition
        // graphics device and the new context remains on the same UI thread.
        let device: ID2D1Device = unsafe { reference.GetDevice()? };
        // SAFETY: Device context creation uses the default options and owns its
        // interface independently from the reference context.
        let context = unsafe { device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
        let properties = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        // SAFETY: Bitmap properties stay alive through both synchronous calls.
        let target = unsafe { context.CreateBitmap(size, None, 0, &properties)? };
        let readback_properties = D2D1_BITMAP_PROPERTIES1 {
            bitmapOptions: D2D1_BITMAP_OPTIONS(
                D2D1_BITMAP_OPTIONS_CPU_READ.0 | D2D1_BITMAP_OPTIONS_CANNOT_DRAW.0,
            ),
            ..properties
        };
        // SAFETY: CPU_READ bitmaps are populated through CopyFromRenderTarget.
        let readback = unsafe { context.CreateBitmap(size, None, 0, &readback_properties)? };
        unsafe {
            context.SetDpi(dpi, dpi);
            context.SetTarget(&target);
        }
        Ok(Self {
            context,
            readback,
            size,
        })
    }

    pub(super) fn clear(&self) {
        let transparent = d2d_color(0, 0, 0, 0.0);
        unsafe { self.context.Clear(Some(&transparent)) };
    }

    pub(super) fn read_pixels(&self) -> windows::core::Result<Vec<u8>> {
        let (row_stride, byte_len) = bgra_buffer_layout(self.size.width, self.size.height)
            .ok_or_else(|| {
                windows::core::Error::from_hresult(windows::core::HRESULT(0x80070057u32 as i32))
            })?;
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(byte_len).map_err(|_| {
            windows::core::Error::from_hresult(windows::core::HRESULT(0x8007000eu32 as i32))
        })?;
        pixels.resize(byte_len, 0);

        // The caller has completed EndDraw. CopyFromRenderTarget performs the
        // required synchronization before making the CPU-readable copy.
        // SAFETY: The readback bitmap was created with CPU_READ | CANNOT_DRAW,
        // and this call copies the completed target into that staging bitmap.
        unsafe {
            self.readback
                .CopyFromRenderTarget(None, &self.context, None)?
        };
        // SAFETY: The readback bitmap was created as CPU-readable and is not
        // used by the GPU while mapped.
        let mapped = unsafe { self.readback.Map(D2D1_MAP_OPTIONS_READ)? };
        let mapped_stride = mapped.pitch as usize;
        let mapped_len = (self.size.height as usize - 1)
            .checked_mul(mapped_stride)
            .and_then(|offset| offset.checked_add(row_stride as usize));
        if mapped.bits.is_null() || mapped_stride < row_stride as usize || mapped_len.is_none() {
            // SAFETY: Map succeeded above and must be paired before returning.
            unsafe { self.readback.Unmap()? };
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                0x80070057u32 as i32,
            )));
        }
        let source = unsafe {
            std::slice::from_raw_parts(mapped.bits.cast_const(), mapped_len.unwrap_or_default())
        };
        for row in 0..self.size.height as usize {
            let source_start = row * mapped_stride;
            let destination_start = row * row_stride as usize;
            pixels[destination_start..destination_start + row_stride as usize]
                .copy_from_slice(&source[source_start..source_start + row_stride as usize]);
        }
        // SAFETY: The mapped span is no longer read after this call.
        unsafe { self.readback.Unmap()? };
        Ok(pixels)
    }
}
