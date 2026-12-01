//! System-level smoke tests using a tiny hand-assembled "BIOS".

use cargosat_core::{Region, Saturn};

fn fake_bios(program: &[u16], literals: &[(usize, u32)]) -> Vec<u8> {
    let mut bios = vec![0u8; 0x80000];
    bios[0..4].copy_from_slice(&0x0000_0200u32.to_be_bytes());
    bios[4..8].copy_from_slice(&0x0600_1000u32.to_be_bytes());
    for (i, op) in program.iter().enumerate() {
        bios[0x200 + i * 2..0x202 + i * 2].copy_from_slice(&op.to_be_bytes());
    }
    for &(addr, v) in literals {
        bios[addr..addr + 4].copy_from_slice(&v.to_be_bytes());
    }
    bios
}

/// sum = 10 + 9 + ... + 1, stored at 0x06000100, then spin.
fn sum_program() -> Vec<u8> {
    fake_bios(
        &[
            0xE00A, // mov #10, r0
            0xE100, // mov #0, r1
            0x310C, // add r0, r1
            0x4010, // dt r0
            0x8BFC, // bf -> add
            0xD202, // mov.l @(0x214), r2
            0x2212, // mov.l r1, @r2
            0xAFFE, // bra self
            0x0009, // nop
            0x0009,
        ],
        &[(0x214, 0x0600_0100)],
    )
}

#[test]
fn sh2_runs_program_from_bios() {
    let mut s = Saturn::new(sum_program(), Region::NorthAmerica);
    s.run_frame();
    let w = &s.bus.wram_high;
    let v = u32::from_be_bytes([w[0x100], w[0x101], w[0x102], w[0x103]]);
    assert_eq!(v, 55);
}

#[test]
fn frame_timing_and_audio_rate() {
    let mut s = Saturn::new(sum_program(), Region::NorthAmerica);
    let mut audio = Vec::new();
    for _ in 0..60 {
        s.run_frame();
        s.drain_audio(&mut audio);
    }
    let rate = s.frame_rate();
    assert!((rate - 59.83).abs() < 0.2, "NTSC frame rate {rate}");
    let frames = audio.len() / 2;
    let expected = (44100.0 * 60.0 / rate) as usize;
    assert!(frames.abs_diff(expected) < 10, "audio frames {frames} expected {expected}");
}

#[test]
fn pal_frame_rate() {
    let s = Saturn::new(sum_program(), Region::Europe);
    let rate = s.frame_rate();
    assert!((rate - 49.9).abs() < 0.3, "PAL frame rate {rate}");
}

/// Prints raw emulation speed; run with `cargo test --release -- --ignored --nocapture`.
#[test]
#[ignore]
fn speed() {
    let mut s = Saturn::new(sum_program(), Region::NorthAmerica);
    let mut audio = Vec::new();
    let t = std::time::Instant::now();
    for _ in 0..600 {
        s.run_frame();
        s.drain_audio(&mut audio);
        audio.clear();
    }
    let dt = t.elapsed().as_secs_f64();
    println!("600 frames in {dt:.2}s -> {:.0} fps", 600.0 / dt);
}
