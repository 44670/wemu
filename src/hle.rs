#[cfg(target_os = "none")]
use crate::handheld::prelude::*;
include!("hle_base.rs");
include!("hle_stubs_generated.rs");
include!("hle_vfs.rs");
include!("hle_helpers.rs");
include!("hle_msvcrt.rs");
include!("hle_winapi.rs");
include!("hle_kernel_file.rs");
include!("hle_kernel_memory.rs");
include!("hle_kernel_module.rs");
include!("hle_kernel_process.rs");
include!("hle_kernel_thread.rs");
include!("hle_kernel_loader.rs");
include!("hle_kernel_sync.rs");
include!("hle_kernel_nls_time.rs");
include!("hle_user_window.rs");
include!("hle_user_thread.rs");
include!("hle_user_dialog.rs");
include!("hle_user_input.rs");
include!("hle_imm.rs");
include!("hle_oleaut.rs");
include!("hle_gdi.rs");
include!("hle_gdi_text.rs");
include!("hle_directx.rs");
include!("hle_directdraw.rs");
include!("hle_directinput.rs");
include!("hle_directsound.rs");
include!("hle_winmm_mci.rs");
include!("hle_winmm_audio.rs");
include!("hle_registry.rs");
include!("hle_shell_commdlg.rs");
include!("hle_winspool.rs");
include!("hle_winsock.rs");

// The handheld LCD consumes RGB565 natively. Borrow the selected, validated
// guest surface for one conversion pass without constructing an RGBA copy.
#[cfg(target_os = "none")]
pub(crate) fn rgb565_source(emu: &Emulator, handle: u32) -> Result<Option<(&[u8], usize)>> {
    let info = read_surface_info(emu, handle)?;
    if info.bpp != 16 {
        return Ok(None);
    }
    let bytes = info
        .pitch
        .checked_mul(info.height)
        .filter(|&n| n <= i32::MAX as u32 && info.width <= info.pitch / 2)
        .ok_or_else(|| Error::Hle("invalid RGB565 surface".into()))? as usize;
    emu.memory.check_range(info.buffer, bytes, "LCD read")?;
    Ok(Some((
        emu.memory.read_slice(info.buffer, bytes)?,
        info.pitch as usize,
    )))
}
