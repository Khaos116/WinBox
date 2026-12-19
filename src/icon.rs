//! 纯代码抗锯齿生成 WinBox 现代图标（圆角渐变底 + 2×2 磁贴工具箱图案）。

/// 生成指定尺寸的 RGBA 像素数据（64×64 或 32×32）。
pub fn render_rgba(size: u32) -> Vec<u8> {
    let s = size as f32;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);

    // 外框圆角矩形参数
    let pad = s * 0.04;
    let half = s * 0.5 - pad;
    let r_outer = s * 0.22;

    // 内部 2×2 磁贴参数
    let tile_half = s * 0.145;
    let tile_r = s * 0.05;
    let offset = s * 0.175;
    let cx0 = s * 0.5;
    let cy0 = s * 0.5;

    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;

            // 外框有向距离 (SDF) 实现平滑抗锯齿
            let d_outer = sd_rounded_box(px - cx0, py - cy0, half, half, r_outer);
            let alpha_outer = (0.5 - d_outer).clamp(0.0, 1.0);
            if alpha_outer <= 0.0 {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }

            // 对角线蓝青渐变 (#1d4ed8 -> #06b6d4)
            let t = ((px + py) / (2.0 * s)).clamp(0.0, 1.0);
            let mut r = lerp(0x1d as f32, 0x06 as f32, t);
            let mut g = lerp(0x4e as f32, 0xb6 as f32, t);
            let mut b = lerp(0xd8 as f32, 0xd4 as f32, t);

            // 顶部柔和光泽
            let sheen = (1.0 - (py / (s * 0.55))).clamp(0.0, 1.0) * 0.14;
            r = lerp(r, 255.0, sheen);
            g = lerp(g, 255.0, sheen);
            b = lerp(b, 255.0, sheen);

            // 4 个 2×2 圆角磁贴
            let tiles = [
                (cx0 - offset, cy0 - offset, (255.0, 255.0, 255.0, 0.96)),
                (cx0 + offset, cy0 - offset, (186.0, 230.0, 253.0, 0.92)),
                (cx0 - offset, cy0 + offset, (186.0, 230.0, 253.0, 0.92)),
                (cx0 + offset, cy0 + offset, (110.0, 231.0, 183.0, 0.98)),
            ];
            for (tx, ty, (tr, tg, tb, ta)) in tiles {
                let d_tile = sd_rounded_box(px - tx, py - ty, tile_half, tile_half, tile_r);
                let cov = (0.5 - d_tile).clamp(0.0, 1.0) * ta;
                if cov > 0.0 {
                    r = lerp(r, tr, cov);
                    g = lerp(g, tg, cov);
                    b = lerp(b, tb, cov);
                }
            }

            let a = (alpha_outer * 255.0).round() as u8;
            rgba.extend_from_slice(&[
                r.round().clamp(0.0, 255.0) as u8,
                g.round().clamp(0.0, 255.0) as u8,
                b.round().clamp(0.0, 255.0) as u8,
                a,
            ]);
        }
    }
    rgba
}

fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - (bx - r);
    let qy = py.abs() - (by - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
