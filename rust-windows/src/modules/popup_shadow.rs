//! Centralized Win32 per-pixel alpha drop-shadow & anti-aliased seam overlay for
//! floating Slint modals, popups, dropdowns, context menus, status pills, and tooltips.
//!
//! Because a 1-bit Win32 `SetWindowRgn` cutout on a CEF child HWND cannot alpha-blend
//! shadows, this module renders true premultiplied BGRA Gaussian-like dual-layer shadows
//! on an owned click-through layered popup (`WS_EX_LAYERED | WS_EX_TRANSPARENT |
//! WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`) positioned strictly above the owner window and
//! its child WebViews. Inside the rounded card interior alpha is strictly `0` so Slint UI
//! and extension HTML popups remain untouched and fully interactive.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowPreset {
    /// Floating modals, popups, dropdowns, extension panels, and context menus.
    Popup,
    /// Compact hover status bar and HTML element tooltip bubble.
    Tooltip,
}

/// Single source of truth for floating elevation geometry, shadow strength, and seam ring.
/// Keep visually aligned with `rust-windows/ui/styles/theme.slint` and
/// `rust-windows/assets/webui/theme.css`.
#[derive(Debug, Clone, Copy)]
pub struct ShadowTokens {
    pub pad_logical: f32,
    pub ambient_sigma_logical: f32,
    pub ambient_offset_y_logical: f32,
    pub ambient_alpha_light: f32,
    pub ambient_alpha_dark: f32,
    pub key_sigma_logical: f32,
    pub key_offset_y_logical: f32,
    pub key_alpha_light: f32,
    pub key_alpha_dark: f32,
    pub seam_alpha_light: f32,
    pub seam_alpha_dark: f32,
}

impl ShadowPreset {
    pub const fn tokens(self) -> ShadowTokens {
        match self {
            ShadowPreset::Popup => ShadowTokens {
                pad_logical: 5.0,
                ambient_sigma_logical: 0.9,
                ambient_offset_y_logical: 0.0,
                ambient_alpha_light: 0.015,
                ambient_alpha_dark: 0.035,
                key_sigma_logical: 1.6,
                key_offset_y_logical: 1.0,
                key_alpha_light: 0.025,
                key_alpha_dark: 0.055,
                seam_alpha_light: 0.10,
                seam_alpha_dark: 0.14,
            },
            ShadowPreset::Tooltip => ShadowTokens {
                pad_logical: 3.0,
                ambient_sigma_logical: 0.5,
                ambient_offset_y_logical: 0.0,
                ambient_alpha_light: 0.0,
                ambient_alpha_dark: 0.0,
                key_sigma_logical: 1.0,
                key_offset_y_logical: 0.0,
                key_alpha_light: 0.015,
                key_alpha_dark: 0.035,
                seam_alpha_light: 0.09,
                seam_alpha_dark: 0.12,
            },
        }
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use super::ShadowPreset;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        ClientToScreen, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC,
        ReleaseDC, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        BLENDFUNCTION, DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, IsIconic, IsWindow, IsWindowVisible,
        RegisterClassW, SetWindowPos, ShowWindow, UpdateLayeredWindow, SWP_NOACTIVATE,
        SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNA, ULW_ALPHA, WNDCLASSW, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
    };

    const CLASS_NAME: &[u16] = &[
        b'K' as u16, b'e' as u16, b's' as u16, b't' as u16, b'r' as u16, b'e' as u16, b'l' as u16,
        b'P' as u16, b'o' as u16, b'p' as u16, b'u' as u16, b'p' as u16, b'S' as u16, b'h' as u16,
        b'a' as u16, b'd' as u16, b'o' as u16, b'w' as u16, b'V' as u16, b'1' as u16, 0,
    ];

    static CLASS_READY: OnceLock<bool> = OnceLock::new();

    unsafe extern "system" fn shadow_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn ensure_class_registered() -> bool {
        *CLASS_READY.get_or_init(|| unsafe {
            let h_instance = GetModuleHandleW(ptr::null());
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(shadow_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: h_instance,
                hIcon: ptr::null_mut(),
                hCursor: ptr::null_mut(),
                hbrBackground: ptr::null_mut(),
                lpszMenuName: ptr::null(),
                lpszClassName: CLASS_NAME.as_ptr(),
            };
            let atom = RegisterClassW(&wc);
            // Succeeds on first register or if class already exists in module.
            atom != 0
        })
    }

    #[inline]
    fn sd_rounded_rect(px: f32, py: f32, hx: f32, hy: f32, r: f32) -> f32 {
        let qx = px.abs() - hx + r;
        let qy = py.abs() - hy + r;
        let out_x = qx.max(0.0);
        let out_y = qy.max(0.0);
        (out_x * out_x + out_y * out_y).sqrt() + qx.max(qy).min(0.0) - r
    }

    #[inline]
    fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
        let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    /// Approximate Gaussian falloff outside the card edge so elevation looks soft,
    /// natural, and free of harsh banding rings.
    #[inline]
    fn shadow_falloff(dist: f32, sigma: f32) -> f32 {
        if sigma <= 0.1 {
            return 0.0;
        }
        let d = dist.max(0.0);
        let g = (-0.5 * (d / sigma) * (d / sigma)).exp();
        // Slight soft clamp so the shadow reaches 0 cleanly before the padded bitmap edge.
        let fade = 1.0 - smoothstep(sigma * 2.1, sigma * 3.0, d);
        g * fade
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    struct RenderKey {
        card_w: i32,
        card_h: i32,
        radius: i32,
        dark_mode: bool,
        scale_bits: u32,
    }

    pub struct PopupShadowWindow {
        preset: ShadowPreset,
        hwnd: isize,
        owner_hwnd: isize,
        visible: bool,
        last_key: Option<RenderKey>,
        last_screen_pos: Option<(i32, i32)>,
        last_pad_px: i32,
    }

    impl PopupShadowWindow {
        pub fn new(preset: ShadowPreset) -> Self {
            Self {
                preset,
                hwnd: 0,
                owner_hwnd: 0,
                visible: false,
                last_key: None,
                last_screen_pos: None,
                last_pad_px: 0,
            }
        }

        fn ensure_window(&mut self, owner_hwnd: isize) -> bool {
            if self.hwnd != 0 && self.owner_hwnd == owner_hwnd {
                unsafe {
                    if IsWindow(self.hwnd as HWND) != 0 {
                        return true;
                    }
                }
                self.hwnd = 0;
                self.visible = false;
                self.last_key = None;
                self.last_screen_pos = None;
            }
            self.destroy();
            if owner_hwnd == 0 || !ensure_class_registered() {
                return false;
            }
            unsafe {
                let h_instance = GetModuleHandleW(ptr::null());
                let hwnd = CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                    CLASS_NAME.as_ptr(),
                    ptr::null(),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    owner_hwnd as HWND,
                    ptr::null_mut(),
                    h_instance,
                    ptr::null(),
                );
                if hwnd.is_null() {
                    return false;
                }
                self.hwnd = hwnd as isize;
                self.owner_hwnd = owner_hwnd;
                self.visible = false;
                self.last_key = None;
                self.last_screen_pos = None;
                true
            }
        }

        pub fn destroy(&mut self) {
            if self.hwnd != 0 {
                unsafe {
                    if IsWindow(self.hwnd as HWND) != 0 {
                        // Hide first so DWM drops the layered bitmap immediately with no ghost frame.
                        ShowWindow(self.hwnd as HWND, SW_HIDE);
                        DestroyWindow(self.hwnd as HWND);
                    }
                }
                self.hwnd = 0;
            }
            self.owner_hwnd = 0;
            self.visible = false;
            self.last_key = None;
            self.last_screen_pos = None;
        }

        pub fn hide(&mut self) {
            if self.hwnd != 0 && self.visible {
                unsafe {
                    if IsWindow(self.hwnd as HWND) != 0 {
                        ShowWindow(self.hwnd as HWND, SW_HIDE);
                    }
                }
                self.visible = false;
            }
        }

        /// Synchronize shadow overlay window with the target card rect in owner client pixels.
        /// `rect` is `(x, y, w, h, radius)` in physical pixels relative to `owner_hwnd` client area.
        pub fn sync(
            &mut self,
            owner_hwnd: isize,
            visible: bool,
            rect: Option<(i32, i32, i32, i32, i32)>,
            dark_mode: bool,
            scale: f32,
        ) {
            let Some((cx, cy, cw, ch, cr)) = rect else {
                self.hide();
                return;
            };
            if !visible || owner_hwnd == 0 || cw <= 1 || ch <= 1 {
                self.hide();
                return;
            }
            // Match the 1px-inscribed CEF SetWindowRgn cutout so the feathered shadow starts
            // seamlessly at the exact outermost visible card pixel with zero 1px gap or bleed.
            let inset = if cw > 4 && ch > 4 { 1 } else { 0 };
            let cx = cx + inset;
            let cy = cy + inset;
            let cw = cw - inset * 2;
            let ch = ch - inset * 2;
            let cr = cr.saturating_sub(inset).max(0);
            unsafe {
                let owner = owner_hwnd as HWND;
                if IsWindow(owner) == 0 || IsIconic(owner) != 0 || IsWindowVisible(owner) == 0 {
                    self.hide();
                    return;
                }
            }
            let s = scale.clamp(1.0, 4.0);
            let tokens = self.preset.tokens();
            let pad = (tokens.pad_logical * s).round().max(8.0) as i32;

            let mut origin = POINT { x: cx, y: cy };
            unsafe {
                if ClientToScreen(owner_hwnd as HWND, &mut origin) == 0 {
                    self.hide();
                    return;
                }
            }
            let win_x = origin.x - pad;
            let win_y = origin.y - pad;

            if !self.ensure_window(owner_hwnd) {
                return;
            }

            let key = RenderKey {
                card_w: cw,
                card_h: ch,
                radius: cr.max(0).min(cw / 2).min(ch / 2),
                dark_mode,
                scale_bits: s.to_bits(),
            };

            let needs_redraw = self.last_key != Some(key) || self.last_pad_px != pad;
            if needs_redraw {
                if !self.upload_shadow_bitmap(win_x, win_y, cw, ch, key.radius, pad, dark_mode, s) {
                    self.hide();
                    return;
                }
                self.last_key = Some(key);
                self.last_pad_px = pad;
                self.last_screen_pos = Some((win_x, win_y));
            } else if self.last_screen_pos != Some((win_x, win_y)) {
                unsafe {
                    SetWindowPos(
                        self.hwnd as HWND,
                        ptr::null_mut(),
                        win_x,
                        win_y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                self.last_screen_pos = Some((win_x, win_y));
            }

            if !self.visible {
                unsafe {
                    ShowWindow(self.hwnd as HWND, SW_SHOWNA);
                }
                self.visible = true;
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn upload_shadow_bitmap(
            &self,
            win_x: i32,
            win_y: i32,
            card_w: i32,
            card_h: i32,
            radius: i32,
            pad: i32,
            dark_mode: bool,
            scale: f32,
        ) -> bool {
            let bw = card_w.saturating_add(pad.saturating_mul(2));
            let bh = card_h.saturating_add(pad.saturating_mul(2));
            if bw <= 0 || bh <= 0 || bw > 4096 || bh > 4096 {
                return false;
            }

            let tokens = self.preset.tokens();
            let amb_sigma = tokens.ambient_sigma_logical * scale;
            let amb_off_y = tokens.ambient_offset_y_logical * scale;
            let amb_alpha = if dark_mode {
                tokens.ambient_alpha_dark
            } else {
                tokens.ambient_alpha_light
            };
            let key_sigma = tokens.key_sigma_logical * scale;
            let key_off_y = tokens.key_offset_y_logical * scale;
            let key_alpha = if dark_mode {
                tokens.key_alpha_dark
            } else {
                tokens.key_alpha_light
            };
            let seam_alpha = if dark_mode {
                tokens.seam_alpha_dark
            } else {
                tokens.seam_alpha_light
            };

            unsafe {
                let screen_dc = GetDC(ptr::null_mut());
                if screen_dc.is_null() {
                    return false;
                }
                let mem_dc = CreateCompatibleDC(screen_dc);
                if mem_dc.is_null() {
                    ReleaseDC(ptr::null_mut(), screen_dc);
                    return false;
                }

                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: bw,
                        // Negative height => top-down DIB matching screen coordinates.
                        biHeight: -bh,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        biSizeImage: 0,
                        biXPelsPerMeter: 0,
                        biYPelsPerMeter: 0,
                        biClrUsed: 0,
                        biClrImportant: 0,
                    },
                    bmiColors: [std::mem::zeroed()],
                };

                let mut bits_ptr: *mut c_void = ptr::null_mut();
                let dib = CreateDIBSection(
                    screen_dc,
                    &bmi,
                    DIB_RGB_COLORS,
                    &mut bits_ptr,
                    ptr::null_mut(),
                    0,
                );
                if dib.is_null() || bits_ptr.is_null() {
                    if !dib.is_null() {
                        DeleteObject(dib as HGDIOBJ);
                    }
                    DeleteDC(mem_dc);
                    ReleaseDC(ptr::null_mut(), screen_dc);
                    return false;
                }

                let pixel_count = (bw as usize) * (bh as usize);
                let out = std::slice::from_raw_parts_mut(bits_ptr as *mut u32, pixel_count);

                let hx = card_w as f32 * 0.5;
                let hy = card_h as f32 * 0.5;
                let r = (radius as f32).clamp(0.0, hx.min(hy));
                let card_cx = pad as f32 + hx;
                let card_cy = pad as f32 + hy;
                // Keep the exterior anti-aliased seam strictly dark in both themes so dark-mode
                // menus/popups never exhibit a glowing white outer halo or bright corner rim.
                let seam_rgb = 0.0_f32;
                // Keep the anti-aliased seam crisp (~1px logical max) across DPI scales.
                let seam_half_w = (0.52 * scale.min(1.5)).max(0.5);

                // Precompute strictly transparent card interior bounds so we skip SDF/exp
                // math over the middle of the popup (zero-initialized by CreateDIBSection).
                let inner_pad = (seam_half_w + 1.5).ceil() as i32;
                let r_ceil = r.ceil() as i32;
                let skip_y_lo = pad + r_ceil + inner_pad;
                let skip_y_hi = pad + card_h - r_ceil - inner_pad;
                let skip_x_lo = pad + inner_pad;
                let skip_x_hi = pad + card_w - inner_pad;
                let can_skip_interior = skip_y_lo < skip_y_hi && skip_x_lo < skip_x_hi;

                let write_shadow_pixel = |out: &mut [u32], row_base: usize, x: i32, py: f32| {
                    let px = x as f32 + 0.5 - card_cx;
                    let d_card = sd_rounded_rect(px, py, hx, hy, r);

                    // Strictly transparent inside the card so Slint UI & HTML popups stay crisp.
                    if d_card < -seam_half_w - 0.65 {
                        out[row_base + x as usize] = 0;
                        return;
                    }

                    // Soft exterior mask prevents shadow bleed inside rounded corners while
                    // avoiding a harsh 1px cutoff right at the perimeter.
                    let outer_mask = smoothstep(-0.35, 0.55, d_card);
                    let mut sh_a = 0.0_f32;
                    if outer_mask > 0.001 {
                        let d_amb = sd_rounded_rect(px, py - amb_off_y, hx, hy, r);
                        let d_key = sd_rounded_rect(px, py - key_off_y, hx, hy, r);
                        let a1 = amb_alpha * shadow_falloff(d_amb, amb_sigma);
                        let a2 = key_alpha * shadow_falloff(d_key, key_sigma);
                        sh_a = (1.0 - (1.0 - a1) * (1.0 - a2)) * outer_mask;
                    }

                    // Anti-aliased hairline seam ring masks any 1-bit Win32 CreateRoundRectRgn
                    // stair-stepping around the four rounded card corners.
                    let ring_cov = (1.0 - smoothstep(seam_half_w - 0.35, seam_half_w + 0.55, d_card.abs()))
                        .clamp(0.0, 1.0);
                    let ring_a = seam_alpha * ring_cov;

                    // Porter-Duff source-over: ring over black shadow.
                    let out_a = (ring_a + sh_a * (1.0 - ring_a)).clamp(0.0, 1.0);
                    if out_a <= 0.002 {
                        out[row_base + x as usize] = 0;
                        return;
                    }
                    let premul_c = (seam_rgb * ring_a).round().clamp(0.0, 255.0) as u32;
                    let a_u8 = (out_a * 255.0).round().clamp(0.0, 255.0) as u32;
                    // Little-endian BGRA packed as u32: 0xAA_RR_GG_BB
                    out[row_base + x as usize] =
                        (a_u8 << 24) | (premul_c << 16) | (premul_c << 8) | premul_c;
                };

                for y in 0..bh {
                    let py = y as f32 + 0.5 - card_cy;
                    let row_base = (y as usize) * (bw as usize);
                    if can_skip_interior && y >= skip_y_lo && y < skip_y_hi {
                        for x in 0..skip_x_lo {
                            write_shadow_pixel(out, row_base, x, py);
                        }
                        for x in skip_x_hi..bw {
                            write_shadow_pixel(out, row_base, x, py);
                        }
                    } else {
                        for x in 0..bw {
                            write_shadow_pixel(out, row_base, x, py);
                        }
                    }
                }

                let old_obj = SelectObject(mem_dc, dib as HGDIOBJ);
                let pt_dst = POINT { x: win_x, y: win_y };
                let sz = SIZE { cx: bw, cy: bh };
                let pt_src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let ok = UpdateLayeredWindow(
                    self.hwnd as HWND,
                    screen_dc,
                    &pt_dst,
                    &sz,
                    mem_dc,
                    &pt_src,
                    0,
                    &blend,
                    ULW_ALPHA,
                ) != 0;

                SelectObject(mem_dc, old_obj);
                DeleteObject(dib as HGDIOBJ);
                DeleteDC(mem_dc);
                ReleaseDC(ptr::null_mut(), screen_dc);
                ok
            }
        }
    }

    impl Drop for PopupShadowWindow {
        fn drop(&mut self) {
            self.destroy();
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::ShadowPreset;

    pub struct PopupShadowWindow;

    impl PopupShadowWindow {
        pub fn new(_preset: ShadowPreset) -> Self {
            Self
        }

        pub fn hide(&mut self) {}

        pub fn destroy(&mut self) {}

        pub fn sync(
            &mut self,
            _owner_hwnd: isize,
            _visible: bool,
            _rect: Option<(i32, i32, i32, i32, i32)>,
            _dark_mode: bool,
            _scale: f32,
        ) {
        }
    }
}

pub use imp::PopupShadowWindow;
