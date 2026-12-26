#![deny(unsafe_op_in_unsafe_fn)]

use super::{bgra_buffer_layout, overlay_surface_error};
use windows::{
    core::Error,
    Win32::{
        Foundation::POINT,
        Graphics::{
            Direct3D11::{ID3D11Texture2D, D3D11_BOX, D3D11_TEXTURE2D_DESC},
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        },
        System::WinRT::Composition::ICompositionDrawingSurfaceInterop,
    },
};

/// Upload premultiplied BGRA pixels into a Composition drawing surface using
/// its Direct3D texture interface. No Direct2D bitmap or draw pass is needed
/// for assets that are already rasterized.
///
/// # Safety
/// `interop` must belong to a live Composition surface on the current UI STA.
/// The pixel slice must remain valid until the synchronous Direct3D upload
/// returns.
pub(super) unsafe fn upload_bgra(
    interop: &ICompositionDrawingSurfaceInterop,
    pixels: &[u8],
    width: u32,
    height: u32,
    operation: &str,
) -> windows::core::Result<()> {
    let (row_pitch, expected_len) = bgra_buffer_layout(width, height)
        .ok_or_else(|| invalid_upload(operation, "Composition texture dimensions are invalid"))?;
    if pixels.len() != expected_len {
        return Err(invalid_upload(
            operation,
            "Composition texture byte length does not match its dimensions",
        ));
    }

    let mut offset = POINT::default();
    // SAFETY: The caller guarantees this surface is used on its creating STA;
    // the returned texture is valid only through the matching EndDraw call.
    let texture = unsafe { interop.BeginDraw::<ID3D11Texture2D>(None, &mut offset) }
        .map_err(|error| overlay_surface_error(operation, error))?;
    let upload_result = (|| -> windows::core::Result<()> {
        let mut description = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `texture` is the live ID3D11Texture2D returned by BeginDraw.
        unsafe { texture.GetDesc(&mut description) };

        let left = u32::try_from(offset.x).map_err(|_| {
            invalid_upload(
                operation,
                "Composition texture returned a negative x offset",
            )
        })?;
        let top = u32::try_from(offset.y).map_err(|_| {
            invalid_upload(
                operation,
                "Composition texture returned a negative y offset",
            )
        })?;
        let right = left
            .checked_add(width)
            .ok_or_else(|| invalid_upload(operation, "Composition texture x bounds overflow"))?;
        let bottom = top
            .checked_add(height)
            .ok_or_else(|| invalid_upload(operation, "Composition texture y bounds overflow"))?;
        if description.Format != DXGI_FORMAT_B8G8R8A8_UNORM
            || description.SampleDesc.Count != 1
            || right > description.Width
            || bottom > description.Height
        {
            return Err(invalid_upload(
                operation,
                "Composition texture format or update bounds are incompatible",
            ));
        }

        let destination = D3D11_BOX {
            left,
            top,
            front: 0,
            right,
            bottom,
            back: 1,
        };
        // SAFETY: The texture owns the device/context used for this upload.
        let device = unsafe { texture.GetDevice()? };
        // SAFETY: GetImmediateContext returns a live context for that device.
        let context = unsafe { device.GetImmediateContext()? };
        // SAFETY: The source is exactly sized BGRA, the destination box is
        // within the texture, and both remain live through this synchronous
        // call. The update offset handles Composition's internal surface atlas.
        unsafe {
            context.UpdateSubresource(
                &texture,
                0,
                Some(&destination),
                pixels.as_ptr().cast(),
                row_pitch,
                0,
            );
        }
        Ok(())
    })();

    // SAFETY: Every successful BeginDraw must be paired, including upload errors.
    let end_result = unsafe { interop.EndDraw() };
    upload_result?;
    end_result.map_err(|error| overlay_surface_error(operation, error))
}

fn invalid_upload(operation: &str, message: &str) -> Error {
    overlay_surface_error(
        operation,
        Error::new(windows::core::HRESULT(0x8007_0057u32 as i32), message),
    )
}
