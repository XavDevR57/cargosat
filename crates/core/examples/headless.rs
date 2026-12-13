//! Headless boot runner for debugging: boots a disc, prints CPU/CD activity and
//! saves screenshots as PNG.
//!
//! `cargo run --release -p cargosat-core --example headless -- <bios> <disc.cue|none> [frames] [out_dir]
//!  [--trace] [--trace-cd] [--trace-smpc] [--trace-dma] [--trace-irq-from=FRAME] [--watch=HEXADDR]
//!  [--backup-cart]`

use std::path::{Path, PathBuf};

use cargosat_core::{region_for_areas, Region, Saturn};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flags: Vec<&String> = args.iter().filter(|a| a.starts_with("--")).collect();
    let pos: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    if pos.len() < 2 {
        eprintln!("usage: headless <bios> <disc> [frames] [out_dir] [--trace-cd]");
        std::process::exit(2);
    }
    let bios = std::fs::read(pos[0]).expect("bios");
    let frames: u64 = pos.get(2).and_then(|s| s.parse().ok()).unwrap_or(1200);
    let out = PathBuf::from(pos.get(3).map(|s| s.as_str()).unwrap_or("headless-out"));
    std::fs::create_dir_all(&out).unwrap();

    let mut s = Saturn::new(bios, Region::Europe);
    if pos[1].as_str() != "none" {
        let info = s.load_disc(Path::new(pos[1])).expect("disc");
        let region = region_for_areas(&info.areas, Region::Europe);
        s.set_region(region);
        s.reset();
        println!("disc: {} [{}] areas={} -> {:?}", info.title, info.product, info.areas, region);
    }
    if flags.iter().any(|f| *f == "--backup-cart") {
        s.set_cart(cargosat_core::CartKind::Backup(cargosat_core::BackupSize::Mbit32));
    }
    s.bus.cdb.trace = flags.iter().any(|f| *f == "--trace-cd");
    let trace = flags.iter().any(|f| *f == "--trace");
    s.trace = trace;
    s.bus.smpc.trace = flags.iter().any(|f| *f == "--trace-smpc");
    s.bus.trace_dma = flags.iter().any(|f| *f == "--trace-dma");
    s.bus.vdp2.deinterlace = match flags.iter().find_map(|f| f.strip_prefix("--deinterlace=")) {
        Some("weave") => cargosat_core::Deinterlace::Weave,
        Some("bob") => cargosat_core::Deinterlace::Bob,
        Some("blend") => cargosat_core::Deinterlace::Blend,
        _ => cargosat_core::Deinterlace::Adaptive,
    };
    let watch = flags
        .iter()
        .find_map(|f| f.strip_prefix("--watch="))
        .and_then(|h| u32::from_str_radix(h, 16).ok())
        .unwrap_or(0);
    let trace_cd_from: u64 = flags.iter().find_map(|f| f.strip_prefix("--trace-cd-from=")).and_then(|v| v.parse().ok()).unwrap_or(u64::MAX);
    let trace_irq_from: u64 = flags.iter().find_map(|f| f.strip_prefix("--trace-irq-from=")).and_then(|v| v.parse().ok()).unwrap_or(u64::MAX);
    let shots_from: u64 = flags.iter().find_map(|f| f.strip_prefix("--from=")).and_then(|v| v.parse().ok()).unwrap_or(0);
    let every: u64 = flags.iter().find_map(|f| f.strip_prefix("--every=")).and_then(|v| v.parse().ok()).unwrap_or(300);

    // --press=start@1200-1210: hold buttons on pad 1 during a frame range.
    let presses: Vec<(u16, u64, u64)> = flags
        .iter()
        .filter_map(|f| f.strip_prefix("--press="))
        .filter_map(|p| {
            let (names, range) = p.split_once('@')?;
            let (a, b) = range.split_once('-').unwrap_or((range, range));
            let mask = names.split('+').map(button_mask).fold(0, |m, b| m | b);
            Some((mask, a.parse().ok()?, b.parse().ok()?))
        })
        .collect();

    let mut audio = Vec::new();
    for f in 1..=frames {
        let pad = presses.iter().filter(|p| (p.1..=p.2).contains(&f)).fold(0, |m, p| m | p.0);
        s.set_pad(0, pad);
        // The SH-2s are recreated on reset, so re-arm their trace flag every frame.
        s.msh2.trace = trace;
        s.ssh2.trace = trace;
        s.msh2.watch = watch;
        s.ssh2.watch = watch;
        s.msh2.trace_irq = f >= trace_irq_from;
        s.bus.scu.trace = f >= trace_irq_from;
        if f == trace_cd_from {
            s.bus.cdb.trace = true;
        }
        s.run_frame();
        audio.clear();
        s.drain_audio(&mut audio);
        if f % 60 == 0 {
            println!(
                "frame {f:5}: msh2 pc={:08X} pr={:08X} sr={:03X}  ssh2 pc={:08X}",
                s.msh2.pc, s.msh2.pr, s.msh2.sr, s.ssh2.pc
            );
        }
        if (f >= shots_from && f % every == 0) || f == frames {
            let (fb, w, h, stride) = s.framebuffer();
            let path = out.join(format!("frame_{f:05}.png"));
            write_png(&path, fb, w, h, stride);
            let lit = (0..h).map(|y| fb[y * stride..y * stride + w].iter().filter(|&&p| p != 0).count()).sum::<usize>();
            println!("  shot {f}: {w}x{h}, {lit} non-black pixels, TVMD={:04X} | VDP1 {}", s.bus.vdp2.regs[0], s.bus.vdp1.debug_regs());
        }
    }
    let r = &s.bus.vdp2.regs;
    println!(
        "VDP2 TVMD={:04X} BGON={:04X} SPCTL={:04X} PRISA={:04X} PRINA={:04X} PRINB={:04X} PRIR={:04X} | VDP1 {}",
        r[0], r[0x20 / 2], r[0xE0 / 2], r[0xF0 / 2], r[0xF8 / 2], r[0xFA / 2], r[0xFC / 2], s.bus.vdp1.debug_regs()
    );
    if flags.iter().any(|f| *f == "--vdp1") {
        // Displayed VDP1 framebuffer: RGB dots as is, palette dots as grey levels.
        let fb = s.bus.vdp1.display_fb();
        let px: Vec<u32> = fb
            .iter()
            .map(|&v| {
                if v & 0x8000 != 0 && v & 0x7FFF != 0 {
                    let (r, g, b) = ((v & 0x1F) as u32, ((v >> 5) & 0x1F) as u32, ((v >> 10) & 0x1F) as u32);
                    (r << 19) | (g << 11) | (b << 3)
                } else if v != 0 {
                    let l = 0x40 + ((v as u32 * 37) & 0xBF);
                    (l << 16) | (l << 8) | l | if v & 0x8000 != 0 { 0xFF0000 } else { 0 }
                } else {
                    0
                }
            })
            .collect();
        write_png(&out.join("vdp1.png"), &px, 512, 256, 512);
        std::fs::write(out.join("vdp1_cmds.txt"), s.bus.vdp1.debug_cmds()).unwrap();
    }
    if flags.iter().any(|f| *f == "--ramdump") {
        std::fs::write(out.join("wram_high.bin"), &s.bus.wram_high[..]).unwrap();
        std::fs::write(out.join("wram_low.bin"), &s.bus.wram_low[..]).unwrap();
    }
    let scu = &s.bus.scu;
    println!("SCU imask={:08X} pending={:08X} ilevel={} ivec={:02X}", scu.imask, scu.pending, scu.ilevel, scu.ivec);
    for a in flags.iter().filter_map(|f| f.strip_prefix("--dump=")).filter_map(|h| u32::from_str_radix(h, 16).ok()) {
        println!("dump {a:08X}:");
        dump(&s, a & !1, 0x40);
    }
    print!("VDP2 regs 00-11F:");
    for i in (0x00..0x120).step_by(2) {
        print!("{}{:04X}", if i % 16 == 0 { "\n  " } else { " " }, r[i / 2]);
    }
    println!();
    for (name, cpu) in [("master", &s.msh2), ("slave", &s.ssh2)] {
        println!("{name}: pc={:08X} pr={:08X} sr={:08X} gbr={:08X} vbr={:08X}", cpu.pc, cpu.pr, cpu.sr, cpu.gbr, cpu.vbr);
        for (i, r) in cpu.r.iter().enumerate() {
            print!("r{i}={r:08X}{}", if i % 8 == 7 { "\n" } else { " " });
        }
        dump(&s, cpu.pc.wrapping_sub(0x40) & !1, 0x80);
    }
}

fn button_mask(name: &str) -> u16 {
    use cargosat_core::button::*;
    match name.to_ascii_lowercase().as_str() {
        "up" => UP,
        "down" => DOWN,
        "left" => LEFT,
        "right" => RIGHT,
        "start" => START,
        "a" => A,
        "b" => B,
        "c" => C,
        "x" => X,
        "y" => Y,
        "z" => Z,
        "l" => L,
        "r" => R,
        _ => 0,
    }
}

fn wram_word(s: &Saturn, a: u32) -> Option<u16> {
    let a = a & 0x07FF_FFFF;
    let (mem, off) = match a {
        0x0600_0000..=0x07FF_FFFF => (&s.bus.wram_high, (a & 0xF_FFFF) as usize),
        0x0020_0000..=0x002F_FFFF => (&s.bus.wram_low, (a & 0xF_FFFF) as usize),
        _ => return None,
    };
    Some(u16::from_be_bytes([mem[off], mem[off + 1]]))
}

/// Print `len` bytes of work RAM starting at `start` as 16-bit words.
fn dump(s: &Saturn, start: u32, len: u32) {
    for row in (0..len).step_by(16) {
        print!("  {:08X}:", start + row);
        for w in (0..16).step_by(2) {
            match wram_word(s, start + row + w) {
                Some(v) => print!(" {v:04X}"),
                None => print!(" ----"),
            }
        }
        println!();
    }
}

fn crc32(data: &[u8], mut c: u32) -> u32 {
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    c
}

/// Minimal PNG writer (stored deflate blocks, no compression).
fn write_png(path: &Path, fb: &[u32], w: usize, h: usize, stride: usize) {
    let mut raw = Vec::with_capacity((w * 3 + 1) * h);
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            let p = fb[y * stride + x];
            raw.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
        }
    }
    let mut z = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, c) in chunks.iter().enumerate() {
        z.push((i + 1 == chunks.len()) as u8);
        let n = c.len() as u16;
        z.extend_from_slice(&n.to_le_bytes());
        z.extend_from_slice(&(!n).to_le_bytes());
        z.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |ty: &[u8], data: &[u8]| {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = ty.to_vec();
        body.extend_from_slice(data);
        png.extend_from_slice(&body);
        png.extend_from_slice(&(!crc32(&body, 0xFFFF_FFFF)).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    std::fs::write(path, png).unwrap();
}
