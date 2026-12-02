//! CD block high-level emulation (host interface, buffers, filters,
//! partitions, drive timing, ISO9660 file system helper, authentication).
//!
//! Behaviour follows Mednafen's cdb.cpp closely. Time is measured in CD
//! clocks of 44100 * 256 Hz.

use crate::disc::{Disc, TrackMode, RAW_SECTOR};

pub const CD_CLOCK_HZ: u64 = 44100 * 256;

const NUM_BUFFERS: usize = 200;
const NUM_SEL: usize = 0x18;
const NONE: u8 = 0xFF;

pub const HIRQ_CMOK: u16 = 0x0001;
pub const HIRQ_DRDY: u16 = 0x0002;
pub const HIRQ_CSCT: u16 = 0x0004;
pub const HIRQ_BFUL: u16 = 0x0008;
pub const HIRQ_PEND: u16 = 0x0010;
pub const HIRQ_DCHG: u16 = 0x0020;
pub const HIRQ_ESEL: u16 = 0x0040;
pub const HIRQ_EHST: u16 = 0x0080;
pub const HIRQ_ECPY: u16 = 0x0100;
pub const HIRQ_EFLS: u16 = 0x0200;
pub const HIRQ_SCDQ: u16 = 0x0400;
pub const HIRQ_MPED: u16 = 0x0800;

const ST_BUSY: u8 = 0x00;
const ST_PAUSE: u8 = 0x01;
const ST_STANDBY: u8 = 0x02;
const ST_PLAY: u8 = 0x03;
const ST_SEEK: u8 = 0x04;
const ST_SCAN: u8 = 0x05;
const ST_OPEN: u8 = 0x06;
const ST_NODISC: u8 = 0x07;
const ST_PERIODIC: u8 = 0x20;
const ST_DTREQ: u8 = 0x40;
const ST_WAIT: u8 = 0x80;
const ST_REJECTED: u8 = 0xFF;

const MODE_SEL_FILE: u8 = 0x01;
const MODE_SEL_CHANNEL: u8 = 0x02;
const MODE_SEL_SUBMODE: u8 = 0x04;
const MODE_SEL_CINFO: u8 = 0x08;
const MODE_SEL_SHREV: u8 = 0x10;
const MODE_SEL_FADR: u8 = 0x40;

const SECTOR_CLOCKS: i64 = (CD_CLOCK_HZ / 150) as i64;
const PERIODIC_RELOAD: i64 = 187065;
const SEEK_CPI_DELAY: i64 = 500;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Resetting,
    EjectedWaiting,
    Startup,
    Stopped,
    SeekStart1,
    SeekStart2,
    SeekStart3,
    Seek,
    Play,
    Pause,
}

#[derive(Clone, Copy, Default)]
struct Filter {
    mode: u8,
    true_conn: u8,
    false_conn: u8,
    fad: u32,
    range: u32,
    channel: u8,
    file: u8,
    submode: u8,
    submode_mask: u8,
    cinfo: u8,
    cinfo_mask: u8,
}

#[derive(Clone, Copy)]
struct Partition {
    first: u8,
    last: u8,
    count: u32,
}

#[derive(Clone, Copy, Default)]
struct PosInfo {
    status: u8,
    fad: u32,
    rel_fad: u32,
    ctrl_adr: u8,
    idx: u8,
    tno: u8,
    is_cdrom: bool,
    repcount: u8,
}

#[derive(Clone, Copy, Default)]
struct FileInfo {
    fad: u32,
    size: u32,
    unit_size: u8,
    gap_size: u8,
    fnum: u8,
    attr: u8,
}

impl FileInfo {
    fn to_bytes(self) -> [u8; 12] {
        let mut b = [0u8; 12];
        b[0..4].copy_from_slice(&self.fad.to_be_bytes());
        b[4..8].copy_from_slice(&self.size.to_be_bytes());
        b[8] = self.unit_size;
        b[9] = self.gap_size;
        b[10] = self.fnum;
        b[11] = self.attr;
        b
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DtSrc {
    Buffers,
    Toc,
    SubQ,
    SubRw,
    FileInfo,
}

struct DataTransfer {
    active: bool,
    writing: bool,
    need_buf_free: bool,
    src: DtSrc,
    fnum: u8,
    buf_list: Vec<u8>,
    cur_buf: usize,
    in_offs: u32,
    in_count: u32,
    total: u32,
    prefetch: u32,
}

#[derive(Clone, Copy)]
struct Buffer {
    prev: u8,
    next: u8,
}

pub struct CdBlock {
    disc: Option<Disc>,
    tray_open: bool,

    hirq: u16,
    hirq_mask: u16,
    cdata: [u16; 4],
    results: [u16; 4],
    results_read: bool,
    command_pending: bool,
    /// Clocks the command processor is still busy.
    cmd_busy: i64,
    deferred_irq: u16,
    sw_reset_pending: bool,
    init_countdown: i64,

    data: Vec<[u8; RAW_SECTOR]>,
    bufs: [Buffer; NUM_BUFFERS],
    first_free: u8,
    free_count: u32,
    filters: [Filter; NUM_SEL],
    parts: [Partition; NUM_SEL],
    cd_dev_conn: u8,
    last_buf_dest: u8,
    get_sec_len: u8,
    put_sec_len: u8,
    calced_actual_size: u32,
    fad_search: (u16, u8, u32),

    dt: DataTransfer,
    toc_buf: [u8; 0xCC * 2],
    subq_buf: [u8; 10],
    subrw_buf: [u8; 24],
    file_info: [FileInfo; 256],
    file_info_valid: bool,
    file_info_count: u32,
    file_info_offs: u32,
    file_info_more: bool,
    root_dir: Option<FileInfo>,
    auth_type: u8,

    fls_active: bool,
    fls_countdown: i64,

    phase: Phase,
    drive_counter: i64,
    periodic_counter: i64,
    pos: PosInfo,
    cur_sector: u32,
    sec_pre: Box<[u8; RAW_SECTOR]>,
    sec_pre_in: bool,
    sec_pre_audio: bool,
    play_sector_processed: bool,
    pause_counter: i32,
    play_repeat_counter: u8,
    cur_play_repeat: u8,
    cur_play_start: u32,
    cur_play_end: u32,
    play_end_irq: u16,
    play_cmd_start: u32,
    play_cmd_end: u32,
    play_cmd_rep: u8,
    scan_mode: i8,
    scan_counter: u8,

    cdda: std::collections::VecDeque<(i16, i16)>,
    pub irq_out: bool,
    /// Print every command and its results to stderr (debugging).
    pub trace: bool,
}

fn bcd_to_u8(v: u8) -> u32 {
    ((v >> 4) * 10 + (v & 0xF)) as u32
}

fn sector_fad(d: &[u8; RAW_SECTOR]) -> u32 {
    (bcd_to_u8(d[12]) * 60 + bcd_to_u8(d[13])) * 75 + bcd_to_u8(d[14])
}

impl Default for CdBlock {
    fn default() -> Self {
        Self::new()
    }
}

impl CdBlock {
    pub fn new() -> Self {
        CdBlock {
            disc: None,
            tray_open: false,
            hirq: 0,
            hirq_mask: 0,
            cdata: [0; 4],
            results: [0; 4],
            results_read: true,
            command_pending: false,
            cmd_busy: 0,
            deferred_irq: 0,
            sw_reset_pending: false,
            init_countdown: 0,
            data: vec![[0u8; RAW_SECTOR]; NUM_BUFFERS],
            bufs: [Buffer { prev: NONE, next: NONE }; NUM_BUFFERS],
            first_free: 0,
            free_count: 0,
            filters: [Filter::default(); NUM_SEL],
            parts: [Partition { first: NONE, last: NONE, count: 0 }; NUM_SEL],
            cd_dev_conn: NONE,
            last_buf_dest: NONE,
            get_sec_len: 0,
            put_sec_len: 0,
            calced_actual_size: 0,
            fad_search: (0, 0, 0),
            dt: DataTransfer {
                active: false,
                writing: false,
                need_buf_free: false,
                src: DtSrc::Buffers,
                fnum: 0,
                buf_list: Vec::with_capacity(NUM_BUFFERS),
                cur_buf: 0,
                in_offs: 0,
                in_count: 0,
                total: 0,
                prefetch: 0,
            },
            toc_buf: [0xFF; 0xCC * 2],
            subq_buf: [0; 10],
            subrw_buf: [0xFF; 24],
            file_info: [FileInfo::default(); 256],
            file_info_valid: false,
            file_info_count: 0,
            file_info_offs: 0,
            file_info_more: false,
            root_dir: None,
            auth_type: 0,
            fls_active: false,
            fls_countdown: 0,
            phase: Phase::Resetting,
            drive_counter: i64::MAX,
            periodic_counter: i64::MAX,
            pos: PosInfo::default(),
            cur_sector: 0,
            sec_pre: Box::new([0; RAW_SECTOR]),
            sec_pre_in: false,
            sec_pre_audio: false,
            play_sector_processed: false,
            pause_counter: 0,
            play_repeat_counter: 0,
            cur_play_repeat: 0,
            cur_play_start: 0,
            cur_play_end: 0,
            play_end_irq: 0,
            play_cmd_start: 0,
            play_cmd_end: 0,
            play_cmd_rep: 0,
            scan_mode: -1,
            scan_counter: 0,
            cdda: std::collections::VecDeque::with_capacity(4096),
            irq_out: false,
            trace: false,
        }
    }

    pub fn set_disc(&mut self, disc: Option<Disc>) {
        let had = self.disc.is_some();
        self.disc = disc;
        self.tray_open = false;
        if self.disc.is_none() || had {
            self.auth_type = 0;
            self.file_info_valid = false;
            self.root_dir = None;
            if self.phase != Phase::Resetting {
                self.toc_buf.fill(0xFF);
                self.pos = PosInfo { status: ST_OPEN, fad: 0xFFFFFF, rel_fad: 0xFFFFFF, ctrl_adr: 0xFF, idx: 0xFF, tno: 0xFF, is_cdrom: true, repcount: 0x7F };
                self.trigger_irq(HIRQ_DCHG | HIRQ_EFLS);
                self.phase = Phase::EjectedWaiting;
                self.drive_counter = 1000;
            }
        }
    }

    pub fn has_disc(&self) -> bool {
        self.disc.is_some()
    }

    pub fn reset(&mut self) {
        self.hirq = 0;
        self.hirq_mask = 0;
        self.recalc_irq();
        self.periodic_counter = i64::MAX;
        self.phase = Phase::Resetting;
        self.drive_counter = i64::MAX;
        self.results = [0; 4];
        self.results_read = true;
        self.command_pending = false;
        self.cmd_busy = 0;
        self.deferred_irq = 0;
        self.init_countdown = 4_880_000;
        self.fls_active = false;
    }

    fn recalc_irq(&mut self) {
        self.irq_out = self.hirq & self.hirq_mask != 0;
    }

    fn trigger_irq(&mut self, bits: u16) {
        self.hirq |= bits;
        self.recalc_irq();
    }

    /// Defer an IRQ until the command processor is no longer busy.
    fn eat_then_irq(&mut self, clocks: i64, bits: u16) {
        self.cmd_busy += clocks;
        self.deferred_irq |= bits;
    }

    // ------------------------------------------------------------------
    // Host interface
    // ------------------------------------------------------------------

    pub fn read16(&mut self, offset: u32) -> u16 {
        match offset {
            0 => self.dt_read(),
            2 => self.hirq,
            3 => self.hirq_mask,
            6 => self.results[0],
            7 => self.results[1],
            8 => self.results[2],
            9 => {
                self.results_read = true;
                self.results[3]
            }
            _ => 0,
        }
    }

    pub fn write16(&mut self, offset: u32, v: u16, mask: u16) {
        match offset {
            0 => self.dt_write(v),
            2 => {
                self.hirq &= v | !mask;
                self.recalc_irq();
            }
            3 => {
                self.hirq_mask = (self.hirq_mask & !mask) | (v & mask);
                self.recalc_irq();
            }
            6..=8 => {
                let i = (offset - 6) as usize;
                self.cdata[i] = (self.cdata[i] & !mask) | (v & mask);
            }
            9 => {
                self.cdata[3] = (self.cdata[3] & !mask) | (v & mask);
                if mask == 0xFFFF {
                    self.command_pending = true;
                    // Command decode latency.
                    if self.cmd_busy < 84 {
                        self.cmd_busy = self.cmd_busy.max(0) + 84;
                    }
                }
            }
            _ => {}
        }
    }

    /// Next CDDA stereo sample at 44.1 kHz.
    pub fn cdda_sample(&mut self) -> (i16, i16) {
        self.cdda.pop_front().unwrap_or((0, 0))
    }

    // ------------------------------------------------------------------
    // Timing
    // ------------------------------------------------------------------

    pub fn run(&mut self, clocks: i64) {
        if self.init_countdown > 0 {
            self.init_countdown -= clocks;
            if self.init_countdown <= 0 {
                self.power_on_init();
            }
            return;
        }
        self.drive_run(clocks);

        if self.fls_active {
            self.fls_countdown -= clocks;
            if self.fls_countdown <= 0 {
                self.fls_active = false;
                self.trigger_irq(HIRQ_EFLS);
            }
        }

        self.cmd_busy -= clocks;
        while self.cmd_busy <= 0 {
            if self.deferred_irq != 0 {
                let d = self.deferred_irq;
                self.deferred_irq = 0;
                self.trigger_irq(d);
            }
            if self.sw_reset_pending {
                self.sw_reset_pending = false;
                self.sw_reset();
                self.cmd_busy += 8192 - 180;
                self.deferred_irq = HIRQ_MPED | HIRQ_EFLS | HIRQ_ECPY | HIRQ_EHST | HIRQ_ESEL | HIRQ_CMOK;
                continue;
            }
            if !self.command_pending {
                self.cmd_busy = 0;
                break;
            }
            self.execute_command();
        }
    }

    fn power_on_init(&mut self) {
        self.results_read = true;
        self.dt.active = false;
        self.play_cmd_start = 0;
        self.play_cmd_end = 0;
        self.play_cmd_rep = 0;
        self.cur_play_repeat = 0;
        self.play_repeat_counter = 0;
        self.scan_mode = -1;
        self.drive_counter = 1000;
        self.phase = Phase::EjectedWaiting;
        self.toc_buf.fill(0xFF);
        self.auth_type = 0;
        self.file_info_valid = false;
        self.root_dir = None;
        self.periodic_counter = PERIODIC_RELOAD;
        self.pos = PosInfo { status: ST_OPEN, fad: 0xFFFFFF, rel_fad: 0xFFFFFF, ctrl_adr: 0xFF, idx: 0xFF, tno: 0xFF, is_cdrom: false, repcount: 0 };
        self.cdda.clear();
        self.sw_reset();
        self.pos.status = ST_BUSY;
        self.pos.is_cdrom = false;
        self.cur_sector = 0;
        self.results = [0x0043, 0x4442, 0x4C4F, 0x434B];
        self.results_read = false;
        self.trigger_irq(HIRQ_CMOK | HIRQ_DCHG | HIRQ_ESEL | HIRQ_EHST | HIRQ_MPED | HIRQ_ECPY | HIRQ_EFLS);
    }

    fn sw_reset(&mut self) {
        self.get_sec_len = 0;
        self.put_sec_len = 0;
        self.cd_dev_conn = NONE;
        self.last_buf_dest = NONE;
        self.dt.active = false;
        for i in 0..NUM_SEL {
            self.filters[i] = Filter { true_conn: i as u8, false_conn: NONE, ..Filter::default() };
        }
        self.reset_buffers();
        self.fad_search = (0, 0, 0);
        self.calced_actual_size = 0;
        self.play_end_irq = 0;
        self.cur_play_end = 0x800000;
        self.cur_play_repeat = 0;
        self.clear_pending_sec();
        self.fls_active = false;
        self.file_info_valid = false;
        self.root_dir = None;
    }

    fn clear_pending_sec(&mut self) {
        self.play_end_irq = 0;
        self.sec_pre_in = false;
        self.cdda.clear();
    }

    // ------------------------------------------------------------------
    // Buffers / partitions / filters
    // ------------------------------------------------------------------

    fn reset_buffers(&mut self) {
        for i in 0..NUM_BUFFERS {
            self.bufs[i].prev = if i == 0 { NONE } else { (i - 1) as u8 };
            self.bufs[i].next = if i == NUM_BUFFERS - 1 { NONE } else { (i + 1) as u8 };
        }
        self.first_free = 0;
        self.free_count = NUM_BUFFERS as u32;
        for p in self.parts.iter_mut() {
            *p = Partition { first: NONE, last: NONE, count: 0 };
        }
    }

    fn buf_alloc(&mut self, zero: bool) -> u8 {
        let b = self.first_free;
        debug_assert!(b != NONE);
        if zero {
            self.data[b as usize].fill(0);
        }
        let Buffer { prev, next } = self.bufs[b as usize];
        if prev == NONE {
            self.first_free = next;
        } else {
            self.bufs[prev as usize].next = next;
        }
        if next != NONE {
            self.bufs[next as usize].prev = prev;
        }
        self.free_count -= 1;
        self.bufs[b as usize] = Buffer { prev: NONE, next: NONE };
        b
    }

    fn buf_free(&mut self, b: u8) {
        self.bufs[b as usize] = Buffer { prev: NONE, next: self.first_free };
        if self.first_free != NONE {
            self.bufs[self.first_free as usize].prev = b;
        }
        self.free_count += 1;
        self.first_free = b;
    }

    fn part_link(&mut self, p: usize, b: u8) {
        self.bufs[b as usize].next = NONE;
        if self.parts[p].first == NONE {
            self.parts[p].first = b;
            self.bufs[b as usize].prev = NONE;
        } else {
            let last = self.parts[p].last;
            self.bufs[last as usize].next = b;
            self.bufs[b as usize].prev = last;
        }
        self.parts[p].last = b;
        self.parts[p].count += 1;
    }

    fn part_get(&self, p: usize, mut idx: u32) -> Option<u8> {
        let mut i = self.parts[p].first;
        while i != NONE {
            if idx == 0 {
                return Some(i);
            }
            idx -= 1;
            i = self.bufs[i as usize].next;
        }
        None
    }

    fn part_unlink(&mut self, p: usize, b: u8) {
        self.parts[p].count -= 1;
        let Buffer { prev, next } = self.bufs[b as usize];
        if prev == NONE {
            self.parts[p].first = next;
        } else {
            self.bufs[prev as usize].next = next;
        }
        if next == NONE {
            self.parts[p].last = prev;
        } else {
            self.bufs[next as usize].prev = prev;
        }
        self.bufs[b as usize] = Buffer { prev: NONE, next: NONE };
    }

    fn part_clear(&mut self, p: usize) {
        while self.parts[p].count > 0 {
            let b = self.parts[p].first;
            self.part_unlink(p, b);
            self.buf_free(b);
        }
    }

    fn set_cd_dev_conn(&mut self, f: u8) {
        for fl in self.filters.iter_mut() {
            if fl.false_conn == f {
                fl.false_conn = NONE;
            }
        }
        self.cd_dev_conn = f;
    }

    fn filter_disconnect_input(&mut self, f: u8) {
        if f == NONE {
            return;
        }
        if self.cd_dev_conn == f {
            self.cd_dev_conn = NONE;
        }
        for fl in self.filters.iter_mut() {
            if fl.false_conn == f {
                fl.false_conn = NONE;
            }
        }
    }

    fn filter_set_false_conn(&mut self, f: u8, fconn: u8) {
        self.filter_disconnect_input(fconn);
        self.filters[f as usize].false_conn = fconn;
    }

    fn filter_reset_cond(&mut self, f: usize) {
        let fl = &mut self.filters[f];
        let (t, fc) = (fl.true_conn, fl.false_conn);
        *fl = Filter { true_conn: t, false_conn: fc, ..Filter::default() };
    }

    fn test_filter(&self, f: usize, d: &[u8; RAW_SECTOR]) -> bool {
        let fl = &self.filters[f];
        if fl.mode & MODE_SEL_FADR != 0 {
            let fad = sector_fad(d);
            if fad < fl.fad || fad >= fl.fad.wrapping_add(fl.range) {
                return false;
            }
        }
        let (file, chan, sub, ci) = if d[15] == 2 { (d[16], d[17], d[18], d[19]) } else { (0, 0, 0, 0) };
        let shinv = fl.mode & MODE_SEL_SHREV != 0 && fl.mode & 0x0F != 0;
        if fl.mode & MODE_SEL_FILE != 0 && file != fl.file {
            return shinv;
        }
        if fl.mode & MODE_SEL_CHANNEL != 0 && chan != fl.channel {
            return shinv;
        }
        if fl.mode & MODE_SEL_SUBMODE != 0 && (sub & fl.submode_mask) != fl.submode {
            return shinv;
        }
        if fl.mode & MODE_SEL_CINFO != 0 && (ci & fl.cinfo_mask) != fl.cinfo {
            return shinv;
        }
        !shinv
    }

    fn filter_buf(&mut self, fnum: u8, b: u8) -> u8 {
        let mut cur = fnum;
        let mut iter = NUM_SEL;
        while cur != NONE && iter > 0 {
            iter -= 1;
            let d = self.data[b as usize];
            if self.test_filter(cur as usize, &d) {
                let tc = self.filters[cur as usize].true_conn;
                if tc != NONE {
                    self.part_link(tc as usize, b);
                    return cur;
                }
                cur = NONE;
            } else {
                cur = self.filters[cur as usize].false_conn;
            }
        }
        self.buf_free(b);
        NONE
    }

    // ------------------------------------------------------------------
    // Status helpers
    // ------------------------------------------------------------------

    fn base_status(&self, rejected: bool, hb: u8) -> u16 {
        if rejected {
            return ST_REJECTED as u16;
        }
        let s = if self.tray_open {
            ST_OPEN
        } else if self.disc.is_none() {
            ST_NODISC
        } else {
            self.pos.status
        };
        (s | hb) as u16
    }

    fn make_report(&mut self, rejected: bool, hb: u8) {
        self.results[0] = (self.base_status(rejected, hb) << 8) | ((self.pos.is_cdrom as u16) << 7) | (self.pos.repcount as u16 & 0x7F);
        self.results[1] = ((self.pos.ctrl_adr as u16) << 8) | self.pos.tno as u16;
        self.results[2] = ((self.pos.idx as u16) << 8) | ((self.pos.fad >> 16) as u16 & 0xFF);
        self.results[3] = self.pos.fad as u16;
    }

    fn status_results(&mut self, rejected: bool, hb: u8) {
        self.make_report(rejected, hb);
        self.results_read = false;
        self.command_pending = false;
        self.trigger_irq(HIRQ_CMOK);
    }

    fn basic_results(&mut self, r0: u32, r1: u32, r2: u32, r3: u32) {
        self.results = [r0 as u16, r1 as u16, r2 as u16, r3 as u16];
        self.results_read = false;
        self.command_pending = false;
        self.trigger_irq(HIRQ_CMOK);
    }

    fn st(&self) -> u32 {
        (self.base_status(false, 0) as u32) << 8
    }

    fn translate_toc(&mut self) {
        self.toc_buf.fill(0xFF);
        let disc = match &self.disc {
            Some(d) => d,
            None => return,
        };
        for t in &disc.tracks {
            if (1..100).contains(&t.number) {
                let i = (t.number as usize - 1) * 4;
                self.toc_buf[i] = t.ctrl_adr;
                self.toc_buf[i + 1] = (t.start_fad >> 16) as u8;
                self.toc_buf[i + 2] = (t.start_fad >> 8) as u8;
                self.toc_buf[i + 3] = t.start_fad as u8;
            }
        }
        let first = &disc.tracks[0];
        let last = disc.tracks.last().unwrap();
        let o = 99 * 4;
        self.toc_buf[o] = first.ctrl_adr;
        self.toc_buf[o + 1] = disc.first_track();
        self.toc_buf[o + 2] = 0;
        self.toc_buf[o + 3] = 0;
        self.toc_buf[o + 4] = last.ctrl_adr;
        self.toc_buf[o + 5] = disc.last_track();
        self.toc_buf[o + 6] = 0;
        self.toc_buf[o + 7] = 0;
        let lo = disc.leadout_fad;
        self.toc_buf[o + 8] = last.ctrl_adr;
        self.toc_buf[o + 9] = (lo >> 16) as u8;
        self.toc_buf[o + 10] = (lo >> 8) as u8;
        self.toc_buf[o + 11] = lo as u8;
    }

    // ------------------------------------------------------------------
    // Drive
    // ------------------------------------------------------------------

    fn toc_bounds(&self) -> (u8, u8, u32) {
        match &self.disc {
            Some(d) => (d.first_track(), d.last_track(), d.leadout_fad),
            None => (1, 1, 150),
        }
    }

    fn track_info(&self, tno: u8) -> (u32, u8) {
        if let Some(d) = &self.disc {
            if let Some(t) = d.tracks.iter().find(|t| t.number == tno) {
                return (t.start_fad, t.ctrl_adr);
            }
        }
        (150, 0x41)
    }

    fn update_pos_from_fad(&mut self, fad: u32) {
        self.pos.fad = fad;
        let (_, _, leadout) = self.toc_bounds();
        if let Some(d) = &self.disc {
            if fad >= leadout {
                self.pos.tno = 0xAA;
                self.pos.idx = 1;
                self.pos.rel_fad = fad - leadout;
                return;
            }
            let ti = d.track_index_for_fad(fad);
            let t = &d.tracks[ti];
            self.pos.tno = t.number;
            self.pos.ctrl_adr = t.ctrl_adr;
            if fad >= t.start_fad {
                self.pos.idx = 1;
                self.pos.rel_fad = fad - t.start_fad;
            } else {
                self.pos.idx = 0;
                self.pos.rel_fad = t.start_fad - fad;
            }
        }
    }

    fn seek_start1(&mut self) {
        if self.cur_play_start & 0x800000 != 0 {
            let (_, _, leadout) = self.toc_bounds();
            let fad = (self.cur_play_start & 0x7FFFFF).clamp(150, leadout);
            self.update_pos_from_fad(fad);
            self.pos.idx = 1;
        } else {
            let (first, last, _) = self.toc_bounds();
            let tt = (((self.cur_play_start >> 8) & 0xFF) as u8).clamp(first, last);
            let (fad, ca) = self.track_info(tt);
            self.pos.tno = tt;
            self.pos.idx = 1;
            self.pos.fad = fad;
            self.pos.rel_fad = 0;
            self.pos.ctrl_adr = ca;
        }
    }

    fn seek_start2(&mut self, delay_sub: i64) {
        self.pos.status = ST_BUSY;
        self.pos.is_cdrom = false;
        self.pos.repcount = self.play_repeat_counter & 0xF;
        self.phase = Phase::SeekStart3;
        self.drive_counter = 256000 - delay_sub;
    }

    fn force_complete_pending_seek_startup(&mut self) {
        if self.phase == Phase::SeekStart1 {
            self.seek_start1();
            self.seek_start2(0);
        } else if self.phase == Phase::SeekStart2 {
            self.seek_start2(0);
        }
    }

    fn start_seek(&mut self, target: u32, end: u32, repeat: u8, end_irq: u16, no_pickup_change: bool) {
        if self.disc.is_none() {
            return;
        }
        self.force_complete_pending_seek_startup();
        self.play_repeat_counter = 0;
        if !no_pickup_change {
            self.clear_pending_sec();
        }
        self.cur_play_start = target;
        self.cur_play_end = end;
        self.cur_play_repeat = repeat;
        self.play_end_irq = end_irq;
        if no_pickup_change && self.phase == Phase::Play && self.scan_mode < 0 {
            return;
        }
        self.scan_mode = -1;
        self.pos.status = ST_BUSY;
        self.phase = if no_pickup_change { Phase::SeekStart2 } else { Phase::SeekStart1 };
        self.periodic_counter = PERIODIC_RELOAD;
        self.drive_counter = SEEK_CPI_DELAY;
    }

    fn start_scan(&mut self, mode: bool) {
        if self.disc.is_none() {
            return;
        }
        self.force_complete_pending_seek_startup();
        self.clear_pending_sec();
        self.play_sector_processed = false;
        self.scan_mode = mode as i8;
        self.scan_counter = 0;
        self.pos.status = ST_BUSY;
        self.cur_play_repeat = 0;
        self.periodic_counter = PERIODIC_RELOAD;
        if self.phase != Phase::Play {
            self.phase = Phase::SeekStart2;
            self.drive_counter = SEEK_CPI_DELAY;
        }
    }

    fn check_end_met(&self) -> bool {
        let mut end = self.pos.tno == 0xAA;
        let (first, last, _) = self.toc_bounds();
        if self.cur_play_end != 0 {
            if self.cur_play_end & 0x800000 != 0 {
                end |= self.pos.fad >= (self.cur_play_end & 0x7FFFFF);
            } else {
                let et = (((self.cur_play_end >> 8) & 0xFF) as u8).clamp(first, last);
                let ei = ((self.cur_play_end & 0xFF) as u8).clamp(1, 99);
                end |= self.pos.tno > et || (self.pos.tno == et && self.pos.idx > ei);
            }
        }
        if self.cur_play_start & 0x800000 != 0 {
            end |= self.pos.fad < (self.cur_play_start & 0x7FFFFF);
        } else {
            let st = (((self.cur_play_start >> 8) & 0xFF) as u8).clamp(first, last);
            end |= self.pos.tno < st;
        }
        end
    }

    fn check_buf_pause_resume(&mut self) {
        if self.phase == Phase::Pause && !self.check_end_met() && self.free_count > 0 {
            self.sec_pre_in = false;
            self.pos.status = ST_BUSY;
            self.phase = Phase::SeekStart2;
            self.drive_counter = SEEK_CPI_DELAY;
            self.periodic_counter = PERIODIC_RELOAD;
        }
    }

    fn sector_is_data(&self) -> bool {
        !self.sec_pre_audio
    }

    fn read_pre_sector(&mut self) {
        let fad = self.cur_sector;
        let audio = match &self.disc {
            Some(d) => d.track_for_fad(fad).map(|t| t.mode == TrackMode::Audio).unwrap_or(false),
            None => false,
        };
        if let Some(d) = &mut self.disc {
            d.read_raw(fad, &mut self.sec_pre);
        }
        self.sec_pre_audio = audio;
        self.sec_pre_in = true;
        self.update_pos_from_fad(fad);
    }

    fn buffer_cdda(&mut self, shift: u32) {
        if self.cdda.len() > 588 * 4 {
            return;
        }
        if self.cdda.is_empty() {
            for _ in 0..4 {
                self.cdda.push_back((0, 0));
            }
        }
        for i in 0..588 {
            let l = i16::from_le_bytes([self.sec_pre[i * 4], self.sec_pre[i * 4 + 1]]) >> shift;
            let r = i16::from_le_bytes([self.sec_pre[i * 4 + 2], self.sec_pre[i * 4 + 3]]) >> shift;
            self.cdda.push_back((l, r));
        }
    }

    fn drive_run(&mut self, clocks: i64) {
        if self.phase == Phase::Resetting {
            return;
        }
        self.drive_counter -= clocks;
        self.periodic_counter -= clocks;
        let mut guard = 0;
        while self.drive_counter <= 0 && guard < 64 {
            guard += 1;
            match self.phase {
                Phase::Resetting => {
                    self.drive_counter = i64::MAX / 2;
                }
                Phase::EjectedWaiting => {
                    if self.disc.is_some() {
                        self.pos.status = ST_BUSY;
                        self.phase = Phase::Startup;
                        self.drive_counter += CD_CLOCK_HZ as i64;
                    } else {
                        self.pos.status = ST_NODISC;
                        self.drive_counter += 1000;
                    }
                }
                Phase::Startup => {
                    self.translate_toc();
                    self.start_seek(0x800096, 0x800000, 0, 0, false);
                }
                Phase::Stopped => {
                    self.pos.status = ST_STANDBY;
                    self.drive_counter += 2000;
                }
                Phase::SeekStart1 => {
                    self.seek_start1();
                    self.seek_start2(SEEK_CPI_DELAY);
                }
                Phase::SeekStart2 => {
                    self.seek_start2(SEEK_CPI_DELAY);
                }
                Phase::SeekStart3 => {
                    let delta = self.pos.fad as i64 - self.cur_sector as i64;
                    let mut t = 12 * SECTOR_CLOCKS;
                    t += delta.abs() * if delta < 0 { 28 } else { 26 };
                    if delta < 0 || delta >= 150 {
                        t += SECTOR_CLOCKS;
                    }
                    self.pos.status = ST_SEEK;
                    self.phase = Phase::Seek;
                    self.drive_counter += t;
                    self.cur_sector = self.pos.fad;
                }
                Phase::Seek => {
                    self.play_sector_processed = false;
                    self.phase = Phase::Play;
                    self.drive_counter += SECTOR_CLOCKS;
                }
                Phase::Play | Phase::Pause => {
                    if self.phase == Phase::Play && self.sec_pre_in {
                        self.process_play_sector();
                    }
                    self.periodic_counter = 17712;
                    if !self.sec_pre_in {
                        self.read_pre_sector();
                    }
                    self.drive_counter += if self.sector_is_data() { SECTOR_CLOCKS } else { SECTOR_CLOCKS * 2 };
                }
            }
        }
        if self.periodic_counter <= 0 {
            self.periodic();
        }
    }

    fn process_play_sector(&mut self) {
        if self.scan_mode >= 0 {
            if !self.sector_is_data() {
                self.buffer_cdda(2);
            }
            self.pos.is_cdrom = false;
            self.sec_pre_in = false;
        } else if !self.sector_is_data() {
            self.buffer_cdda(0);
            self.pos.is_cdrom = false;
            self.sec_pre_in = false;
        } else {
            self.pos.is_cdrom = true;
            if self.free_count > 0 {
                if self.auth_type != 0 {
                    let b = self.buf_alloc(false);
                    self.data[b as usize] = *self.sec_pre;
                    self.last_buf_dest = self.filter_buf(self.cd_dev_conn, b);
                }
                if self.trace {
                    eprintln!(
                        "CDB sector fad={:X} conn={:02X} -> filter {:02X} free={}",
                        sector_fad(&self.sec_pre),
                        self.cd_dev_conn,
                        self.last_buf_dest,
                        self.free_count
                    );
                }
                self.sec_pre_in = false;
                self.trigger_irq(HIRQ_CSCT);
                if self.free_count == 0 {
                    self.trigger_irq(HIRQ_BFUL);
                }
            }
        }
        if !self.sec_pre_in {
            self.play_sector_processed = true;
            if self.scan_mode >= 0 {
                self.scan_counter += if self.sector_is_data() { 1 } else { 2 };
                if self.scan_counter >= 6 {
                    self.scan_counter = 0;
                    let cs = self.cur_sector as u64;
                    if self.scan_mode == 0 {
                        self.cur_sector += 102 + ((1773936 * cs + (1 << 31)) >> 32) as u32;
                    } else {
                        let d = 104 + ((2180000 * cs + (1 << 31)) >> 32) as u32;
                        self.cur_sector -= d.min(self.cur_sector);
                    }
                } else {
                    self.cur_sector += 1;
                }
            } else {
                self.cur_sector += 1;
            }
        }
    }

    fn periodic(&mut self) {
        self.periodic_counter = PERIODIC_RELOAD;
        if self.sec_pre_in && (self.phase == Phase::Play || self.phase == Phase::Pause) {
            let end_met = self.check_end_met();
            if self.phase == Phase::Pause {
                self.sec_pre_in = false;
                if self.pause_counter == 1 {
                    self.pos.status = ST_PAUSE;
                    if end_met && self.play_end_irq != 0 {
                        if self.play_repeat_counter & 0x80 == 0 {
                            let irq = self.play_end_irq;
                            self.trigger_irq(irq);
                        }
                        self.play_end_irq = 0;
                    }
                    self.pause_counter = -1;
                } else if self.pause_counter == -1 {
                    self.pos.status = ST_PAUSE;
                    if !end_met && self.free_count > 0 {
                        self.pos.status = ST_BUSY;
                        self.phase = Phase::SeekStart2;
                        self.drive_counter = SEEK_CPI_DELAY;
                    }
                } else {
                    self.pause_counter += 1;
                }
            } else if end_met {
                self.sec_pre_in = false;
                if self.play_repeat_counter >= self.cur_play_repeat {
                    self.cur_sector = self.pos.fad;
                    self.pos.status = ST_BUSY;
                    self.phase = Phase::Pause;
                    self.pause_counter = if self.play_end_irq != 0 { 0 } else { 1 };
                } else {
                    if self.play_repeat_counter < 0xE {
                        self.play_repeat_counter += 1;
                    }
                    self.play_repeat_counter |= 0x80;
                    self.seek_start1();
                    self.seek_start2(0);
                }
            } else if self.sector_is_data() && self.free_count == 0 {
                self.sec_pre_in = false;
                self.pos.status = ST_BUSY;
                self.phase = Phase::Pause;
                self.pause_counter = 0;
            } else {
                self.play_repeat_counter &= !0x80;
                if self.play_sector_processed {
                    self.pos.status = if self.scan_mode >= 0 { ST_SCAN } else { ST_PLAY };
                    self.play_sector_processed = false;
                }
            }
        }

        if self.results_read {
            self.make_report(false, ST_PERIODIC);
        }
        self.subq_buf = [
            self.pos.ctrl_adr,
            self.pos.tno,
            self.pos.idx,
            (self.pos.rel_fad >> 16) as u8,
            (self.pos.rel_fad >> 8) as u8,
            self.pos.rel_fad as u8,
            0,
            (self.pos.fad >> 16) as u8,
            (self.pos.fad >> 8) as u8,
            self.pos.fad as u8,
        ];
        self.trigger_irq(HIRQ_SCDQ);
    }

    // ------------------------------------------------------------------
    // Data transfer
    // ------------------------------------------------------------------

    fn dt_set_offs_count(&mut self) {
        if self.dt.writing {
            const OFFS: [u32; 4] = [12, 8, 6, 0];
            const CNT: [u32; 4] = [1024, 1168, 1170, 1176];
            self.dt.in_offs = OFFS[self.put_sec_len as usize & 3];
            self.dt.in_count = CNT[self.put_sec_len as usize & 3];
            return;
        }
        let b = self.dt.buf_list[self.dt.cur_buf] as usize;
        let sd = &self.data[b];
        let (o, c) = match self.get_sec_len {
            0 => {
                if sd[15] == 1 {
                    (8, 1024)
                } else if sd[18] & 0x20 != 0 {
                    (12, 1162)
                } else {
                    (12, 1024)
                }
            }
            1 => (8, 1168),
            2 => (6, 1170),
            _ => (0, 1176),
        };
        self.dt.in_offs = o;
        self.dt.in_count = c;
    }

    fn dt_start_special(&mut self, src: DtSrc, offs: u32, count: u32) {
        self.dt = DataTransfer {
            active: true,
            writing: false,
            need_buf_free: false,
            src,
            fnum: 0,
            buf_list: std::mem::take(&mut self.dt.buf_list),
            cur_buf: 0,
            in_offs: offs,
            in_count: count,
            total: 0,
            prefetch: 0,
        };
        self.dt.buf_list.clear();
    }

    fn dt_read(&mut self) -> u16 {
        if !self.dt.active || self.dt.writing || self.dt.in_count == 0 {
            return 0;
        }
        let o = (self.dt.in_offs as usize) << 1;
        let v = match self.dt.src {
            DtSrc::Toc => u16::from_be_bytes([self.toc_buf[o], self.toc_buf[o + 1]]),
            DtSrc::SubQ => u16::from_be_bytes([self.subq_buf[o.min(8)], self.subq_buf[(o + 1).min(9)]]),
            DtSrc::SubRw => u16::from_be_bytes([self.subrw_buf[o.min(22)], self.subrw_buf[(o + 1).min(23)]]),
            DtSrc::FileInfo => {
                let rec = o / 12;
                let bytes = self.file_info[rec & 0xFF].to_bytes();
                u16::from_be_bytes([bytes[o % 12], bytes[(o % 12) + 1]])
            }
            DtSrc::Buffers => {
                let b = self.dt.buf_list[self.dt.cur_buf] as usize;
                u16::from_be_bytes([self.data[b][o], self.data[b][o + 1]])
            }
        };
        self.dt.in_offs += 1;
        self.dt.in_count -= 1;
        self.dt.total += 1;
        if self.dt.in_count == 0 && self.dt.src == DtSrc::Buffers {
            self.dt.cur_buf += 1;
            if self.dt.cur_buf < self.dt.buf_list.len() {
                self.dt_set_offs_count();
            }
        }
        v
    }

    fn dt_write(&mut self, v: u16) {
        if !self.dt.active || !self.dt.writing || self.dt.in_count == 0 {
            return;
        }
        let b = self.dt.buf_list[self.dt.cur_buf] as usize;
        let o = (self.dt.in_offs as usize) << 1;
        self.data[b][o..o + 2].copy_from_slice(&v.to_be_bytes());
        self.dt.in_offs += 1;
        self.dt.in_count -= 1;
        self.dt.total += 1;
        if self.dt.in_count == 0 {
            self.dt.cur_buf += 1;
            if self.dt.cur_buf < self.dt.buf_list.len() {
                self.dt_set_offs_count();
            }
        }
    }

    // ------------------------------------------------------------------
    // File system
    // ------------------------------------------------------------------

    fn read_record(rr: &[u8]) -> FileInfo {
        let rec_len = rr[0] as usize;
        let fi_len = rr[32] as usize;
        let mut fi = FileInfo {
            fad: 150 + u32::from_be_bytes([rr[6], rr[7], rr[8], rr[9]]),
            size: u32::from_be_bytes([rr[14], rr[15], rr[16], rr[17]]),
            attr: rr[25] & 2,
            unit_size: rr[26],
            gap_size: rr[27],
            fnum: 0,
        };
        let su_offs = 33 + (fi_len | 1);
        if rec_len > su_offs {
            let su_len = rec_len - su_offs;
            if su_len >= 14 && su_offs + su_len <= 256 && rr[su_offs + 6] == b'X' && rr[su_offs + 7] == b'A' {
                fi.attr |= rr[su_offs + 4] & 0xF8;
                fi.fnum = rr[su_offs + 8];
            }
        }
        fi
    }

    fn read_user_sector(&mut self, fad: u32) -> [u8; 2048] {
        let mut raw = [0u8; RAW_SECTOR];
        if let Some(d) = &mut self.disc {
            d.read_raw(fad, &mut raw);
        }
        let off = if raw[15] == 2 { 24 } else { 16 };
        let mut out = [0u8; 2048];
        out.copy_from_slice(&raw[off..off + 2048]);
        out
    }

    /// Execute a directory read synchronously; returns the number of
    /// sectors touched (used to model the delay).
    fn fls_read_dir(&mut self, fiaoffs: u32, fioffs: u32) -> u32 {
        let mut sectors = 0;
        if self.root_dir.is_none() {
            let mut fad = 166;
            loop {
                let s = self.read_user_sector(fad);
                sectors += 1;
                if &s[1..6] != b"CD001" || s[0] == 0xFF {
                    break;
                }
                if s[0] == 1 {
                    self.root_dir = Some(Self::read_record(&s[156..156 + 34 + 222]));
                    break;
                }
                fad += 1;
                if sectors > 32 {
                    break;
                }
            }
        }
        let root = match self.root_dir {
            Some(r) => r,
            None => return sectors,
        };
        let fi = if fiaoffs >= 256 { root } else { self.file_info[fiaoffs as usize] };
        let nsec = (fi.size + 2047) >> 11;
        let mut dir = Vec::with_capacity((nsec as usize) * 2048);
        for i in 0..nsec.min(4096) {
            dir.extend_from_slice(&self.read_user_sector(fi.fad + i));
            sectors += 1;
        }
        let total_max = (fi.size as usize).min(dir.len());

        self.file_info_valid = false;
        let mut pos = 0usize;
        let mut rc: u32 = 0;
        let mut record = [0u8; 256];
        while pos < total_max {
            let len = dir[pos] as usize;
            if len == 0 {
                pos += 1;
                continue;
            }
            record.fill(0);
            for (j, r) in record.iter_mut().enumerate().take(len) {
                *r = *dir.get(pos + j).unwrap_or(&0);
            }
            pos += len;
            if rc < 2 {
                self.file_info[rc as usize] = Self::read_record(&record);
            } else if rc >= fioffs {
                if rc == fioffs {
                    self.file_info_offs = rc;
                    self.file_info_count = 0;
                    self.file_info_more = false;
                } else if self.file_info_count == 0xFE {
                    self.file_info_more = true;
                    break;
                }
                self.file_info[(2 + self.file_info_count) as usize & 0xFF] = Self::read_record(&record);
                self.file_info_count += 1;
            }
            rc += 1;
        }
        if rc <= 2 {
            self.file_info_offs = 0;
            self.file_info_count = 0;
            self.file_info_more = false;
        }
        self.file_info_valid = true;
        sectors
    }

    fn fls_finish(&mut self, sectors: u32) {
        self.fls_active = true;
        self.fls_countdown = 256000 + sectors as i64 * SECTOR_CLOCKS;
        // Drive pauses afterwards.
        self.play_end_irq = 0;
        self.cur_play_end = 0x800000;
        self.cur_play_repeat = 0;
    }

    fn fls_dir_op(&mut self, pnum: u8, fiaoffs: u32, fioffs: u32) {
        self.set_cd_dev_conn(pnum);
        self.filters[pnum as usize].true_conn = pnum;
        self.filter_set_false_conn(pnum, NONE);
        self.part_clear(pnum as usize);
        let n = self.fls_read_dir(fiaoffs, fioffs);
        self.part_clear(pnum as usize);
        self.fls_finish(n);
    }

    fn fls_auth(&mut self) {
        let s = self.read_user_sector(150);
        self.auth_type = if &s[..16] == b"SEGA SEGASATURN " { 4 } else { 2 };
        self.set_cd_dev_conn(NONE);
        self.start_seek(0x800096, 0x800000, 0, 0, false);
        self.fls_finish(2);
    }

    // ------------------------------------------------------------------
    // Commands
    // ------------------------------------------------------------------

    fn execute_command(&mut self) {
        let cd = self.cdata;
        self.execute_command_inner();
        if self.trace {
            let r = self.results;
            eprintln!(
                "CDB cmd {:04X} {:04X} {:04X} {:04X} -> {:04X} {:04X} {:04X} {:04X} hirq={:04X}",
                cd[0], cd[1], cd[2], cd[3], r[0], r[1], r[2], r[3], self.hirq
            );
        }
    }

    fn execute_command_inner(&mut self) {
        let cd = self.cdata;
        let cmd = (cd[0] >> 8) as u8;
        let c0lo = (cd[0] & 0xFF) as u32;
        let hi2 = (cd[2] >> 8) as u8;
        // The command occupies the processor for a few clocks.
        self.cmd_busy += 84;

        match cmd {
            0x00 => self.status_results(false, 0),
            0x01 => {
                let st = self.st();
                self.basic_results(st, 0x0002, 0, 0x0600);
            }
            0x02 => {
                if self.phase == Phase::Startup || self.dt.active {
                    self.status_results(false, ST_WAIT);
                } else {
                    self.basic_results((self.base_status(false, ST_DTREQ) as u32) << 8, 0xCC, 0, 0);
                    self.dt_start_special(DtSrc::Toc, 0, 0xCC);
                    self.eat_then_irq(128, HIRQ_DRDY);
                }
            }
            0x03 => {
                if self.phase == Phase::Startup {
                    self.status_results(false, ST_WAIT);
                } else {
                    let (fad, rsw) = match c0lo {
                        0 => (self.toc_bounds().2, 1u32),
                        1 => (0, 1),
                        _ => (0xFFFFFF, 0xFF),
                    };
                    let st = self.st();
                    self.basic_results(st, 0, (rsw << 8) | (fad >> 16), fad);
                }
            }
            0x04 => {
                self.clear_pending_sec();
                self.cur_play_end = 0x800000;
                self.cur_play_repeat = 0;
                self.pos.status = ST_BUSY;
                self.status_results(false, 0);
                if cd[0] & 1 != 0 {
                    self.cmd_busy += 180;
                    self.sw_reset_pending = true;
                }
            }
            0x06 => {
                if self.dt.active {
                    self.dt.active = false;
                    let total = if self.dt.src == DtSrc::Buffers && !self.dt.writing {
                        let avail: u32 = self.dt.total + self.dt.in_count + self.remaining_dt_words();
                        (self.dt.total + self.dt.prefetch).min(avail)
                    } else {
                        self.dt.total
                    };
                    self.basic_results(((self.base_status(false, 0) as u32) << 8) | (total >> 16), total, 0, 0);
                    if self.dt.writing {
                        let fnum = self.dt.fnum;
                        self.filter_disconnect_input(fnum);
                        let list = std::mem::take(&mut self.dt.buf_list);
                        for &b in &list {
                            self.filter_buf(fnum, b);
                        }
                        self.dt.buf_list = list;
                        if self.free_count == 0 {
                            self.trigger_irq(HIRQ_BFUL);
                        }
                        self.eat_then_irq(270, HIRQ_EHST);
                    } else if self.dt.src == DtSrc::Buffers {
                        if self.dt.need_buf_free {
                            let list = std::mem::take(&mut self.dt.buf_list);
                            for &b in &list {
                                self.buf_free(b);
                            }
                            self.dt.buf_list = list;
                        }
                        self.eat_then_irq(130, HIRQ_EHST);
                    }
                    self.check_buf_pause_resume();
                } else {
                    self.basic_results(((self.base_status(false, 0) as u32) << 8) | 0xFF, 0xFFFF, 0, 0);
                }
            }
            0x10 => {
                let mut psp = (c0lo << 16) | cd[1] as u32;
                let mut pep = (((cd[2] & 0xFF) as u32) << 16) | cd[3] as u32;
                let pm = (cd[2] >> 8) as u8;
                if psp == 0xFFFFFF {
                    psp = self.play_cmd_start;
                }
                if pep == 0xFFFFFF {
                    pep = self.play_cmd_end;
                } else if psp & 0x800000 != 0 && pep & 0x800000 != 0 {
                    pep = 0x800000 | ((psp + pep) & 0x7FFFFF);
                }
                if (psp ^ pep) & 0x800000 != 0 && pep != 0 {
                    self.status_results(true, 0);
                } else {
                    self.play_cmd_start = psp;
                    self.play_cmd_end = pep;
                    if pm & 0x70 == 0 {
                        self.play_cmd_rep = pm & 0xF;
                    }
                    self.pos.status = ST_BUSY;
                    self.status_results(false, 0);
                    let (s, e, r) = (self.play_cmd_start, self.play_cmd_end, self.play_cmd_rep);
                    self.start_seek(s, e, r, HIRQ_PEND, pm & 0x80 != 0);
                }
            }
            0x11 => {
                self.pos.status = ST_BUSY;
                self.status_results(false, 0);
                let sp = (c0lo << 16) | cd[1] as u32;
                if sp == 0 {
                    self.clear_pending_sec();
                    self.pos = PosInfo { status: ST_BUSY, fad: 0xFFFFFF, rel_fad: 0xFFFFFF, ctrl_adr: 0xFF, idx: 0xFF, tno: 0xFF, is_cdrom: true, repcount: 0x7F };
                    self.phase = Phase::Stopped;
                    self.drive_counter = 380000;
                } else if sp == 0xFFFFFF {
                    if self.phase == Phase::Stopped {
                        self.start_seek(0x800096, 0x800000, 0, 0, false);
                    }
                    self.sec_pre_in = false;
                    self.play_end_irq = 0;
                    self.cur_play_end = 0x800000;
                    self.cur_play_repeat = 0;
                } else {
                    self.start_seek(sp, 0x800000, 0, 0, false);
                }
            }
            0x12 => {
                if c0lo >= 2 {
                    self.status_results(true, 0);
                } else {
                    self.pos.status = ST_BUSY;
                    self.status_results(false, 0);
                    self.start_scan(c0lo != 0);
                }
            }
            0x20 => {
                if self.dt.active {
                    self.status_results(false, ST_WAIT);
                } else if c0lo >= 2 {
                    self.status_results(true, 0);
                } else {
                    let dtreq = (self.base_status(false, ST_DTREQ) as u32) << 8;
                    if c0lo == 0 {
                        self.basic_results(dtreq, 5, 0, 0);
                        self.dt_start_special(DtSrc::SubQ, 0, 5);
                    } else {
                        self.basic_results(dtreq, 0xC, 0, 0);
                        self.subrw_buf.fill(0xFF);
                        self.dt_start_special(DtSrc::SubRw, 0, 0xC);
                    }
                    self.eat_then_irq(128, HIRQ_DRDY);
                }
            }
            0x30 => {
                if hi2 as usize >= NUM_SEL && hi2 != NONE {
                    self.status_results(true, 0);
                } else {
                    self.set_cd_dev_conn(hi2);
                    self.status_results(false, 0);
                    self.eat_then_irq(96, HIRQ_ESEL);
                }
            }
            0x31 => {
                let st = self.st();
                self.basic_results(st, 0, (self.cd_dev_conn as u32) << 8, 0);
            }
            0x32 => {
                let st = self.st();
                self.basic_results(st, 0, (self.last_buf_dest as u32) << 8, 0);
            }
            0x40 => {
                if hi2 as usize >= NUM_SEL {
                    self.status_results(true, 0);
                } else {
                    let f = &mut self.filters[hi2 as usize];
                    f.fad = (c0lo << 16) | cd[1] as u32;
                    f.range = (((cd[2] & 0xFF) as u32) << 16) | cd[3] as u32;
                    self.status_results(false, 0);
                    self.eat_then_irq(96, HIRQ_ESEL);
                }
            }
            0x41 => {
                if hi2 as usize >= NUM_SEL {
                    self.status_results(true, 0);
                } else {
                    let f = self.filters[hi2 as usize];
                    let st = self.st();
                    self.basic_results(st | (f.fad >> 16), f.fad, ((hi2 as u32) << 8) | (f.range >> 16), f.range);
                }
            }
            0x42 => {
                if hi2 as usize >= NUM_SEL {
                    self.status_results(true, 0);
                } else {
                    let f = &mut self.filters[hi2 as usize];
                    f.channel = c0lo as u8;
                    f.submode_mask = (cd[1] >> 8) as u8;
                    f.cinfo_mask = cd[1] as u8;
                    f.file = cd[2] as u8;
                    f.submode = (cd[3] >> 8) as u8;
                    f.cinfo = cd[3] as u8;
                    self.status_results(false, 0);
                    self.eat_then_irq(96, HIRQ_ESEL);
                }
            }
            0x43 => {
                if hi2 as usize >= NUM_SEL {
                    self.status_results(true, 0);
                } else {
                    let f = self.filters[hi2 as usize];
                    let st = self.st();
                    self.basic_results(
                        st | f.channel as u32,
                        ((f.submode_mask as u32) << 8) | f.cinfo_mask as u32,
                        ((hi2 as u32) << 8) | f.file as u32,
                        ((f.submode as u32) << 8) | f.cinfo as u32,
                    );
                }
            }
            0x44 => {
                if hi2 as usize >= NUM_SEL {
                    self.status_results(true, 0);
                } else {
                    self.filters[hi2 as usize].mode = c0lo as u8;
                    if c0lo & 0x80 != 0 {
                        self.filter_reset_cond(hi2 as usize);
                    }
                    self.status_results(false, 0);
                    self.eat_then_irq(96, HIRQ_ESEL);
                }
            }
            0x45 => {
                if hi2 as usize >= NUM_SEL {
                    self.status_results(true, 0);
                } else {
                    let st = self.st();
                    self.basic_results(st | self.filters[hi2 as usize].mode as u32, 0, (hi2 as u32) << 8, 0);
                }
            }
            0x46 => {
                let fl = c0lo;
                let tconn = (cd[1] >> 8) as u8;
                let fconn = cd[1] as u8;
                if hi2 as usize >= NUM_SEL
                    || (fl & 1 != 0 && tconn as usize >= NUM_SEL && tconn != NONE)
                    || (fl & 2 != 0 && fconn as usize >= NUM_SEL && fconn != NONE)
                {
                    self.status_results(true, 0);
                } else {
                    if fl & 1 != 0 {
                        self.filters[hi2 as usize].true_conn = tconn;
                    }
                    if fl & 2 != 0 {
                        self.filter_set_false_conn(hi2, fconn);
                    }
                    self.status_results(false, 0);
                    self.eat_then_irq(96, HIRQ_ESEL);
                }
            }
            0x47 => {
                if hi2 as usize >= NUM_SEL {
                    self.status_results(true, 0);
                } else {
                    let f = self.filters[hi2 as usize];
                    let st = self.st();
                    self.basic_results(st, ((f.true_conn as u32) << 8) | f.false_conn as u32, (hi2 as u32) << 8, 0);
                }
            }
            0x48 => {
                let rf = c0lo;
                if rf == 0 {
                    if hi2 as usize >= NUM_SEL {
                        self.status_results(true, 0);
                    } else {
                        self.part_clear(hi2 as usize);
                        self.status_results(false, 0);
                        self.eat_then_irq(150, HIRQ_ESEL);
                        self.check_buf_pause_resume();
                    }
                } else {
                    self.status_results(false, 0);
                    self.cmd_busy += if rf & 0xAC != 0 { 400 } else { 300 };
                    for p in 0..NUM_SEL {
                        if rf & 0x04 != 0 {
                            self.part_clear(p);
                        }
                        if rf & 0x10 != 0 {
                            self.filter_reset_cond(p);
                        }
                        if rf & 0x20 != 0 {
                            if p as u8 == self.cd_dev_conn {
                                self.cd_dev_conn = NONE;
                            }
                            if (self.filters[p].false_conn as usize) < NUM_SEL {
                                self.filters[p].false_conn = NONE;
                            }
                        }
                        if rf & 0x40 != 0 {
                            self.filters[p].true_conn = p as u8;
                        }
                        if rf & 0x80 != 0 {
                            self.filters[p].false_conn = NONE;
                        }
                    }
                    self.deferred_irq |= HIRQ_ESEL;
                    self.check_buf_pause_resume();
                }
            }
            0x50 => {
                let st = self.st();
                self.basic_results(st, self.free_count, 0x18 << 8, NUM_BUFFERS as u32);
            }
            0x51 => {
                if hi2 as usize >= NUM_SEL {
                    self.status_results(true, 0);
                } else {
                    let st = self.st();
                    self.basic_results(st, 0, 0, self.parts[hi2 as usize].count);
                }
            }
            0x52 => {
                if hi2 as usize >= NUM_SEL {
                    self.status_results(true, 0);
                } else {
                    let p = hi2 as usize;
                    let cnt = self.parts[p].count as i32;
                    let mut offs = cd[1] as i32;
                    let mut numsec = cd[3] as i32;
                    if offs == 0xFFFF {
                        offs = cnt - 1;
                    }
                    if numsec == 0xFFFF {
                        numsec = cnt - offs;
                    }
                    if (self.dt.active && self.dt.writing) || numsec <= 0 || offs < 0 || offs + numsec > cnt {
                        self.status_results(false, ST_WAIT);
                    } else {
                        self.status_results(false, 0);
                        let mut acc = 0u32;
                        let mut b = self.part_get(p, offs as u32).unwrap_or(NONE);
                        for _ in 0..numsec {
                            if b == NONE {
                                break;
                            }
                            let sd = &self.data[b as usize];
                            acc += match self.get_sec_len {
                                0 => {
                                    if sd[15] == 2 && sd[18] & 0x20 != 0 {
                                        1162
                                    } else {
                                        1024
                                    }
                                }
                                1 => 1168,
                                2 => 1170,
                                _ => 1176,
                            };
                            b = self.bufs[b as usize].next;
                        }
                        self.calced_actual_size = acc;
                        self.eat_then_irq(240, HIRQ_ESEL);
                    }
                }
            }
            0x53 => {
                let st = self.st();
                let s = self.calced_actual_size;
                self.basic_results(st | (s >> 16), s, 0, 0);
            }
            0x54 => {
                let p = hi2 as usize;
                let offs = cd[1] as u32;
                if p >= NUM_SEL || (offs != 0xFFFF && offs >= self.parts[p].count) || self.parts[p].count == 0 {
                    self.status_results(true, 0);
                } else {
                    let b = if offs == 0xFFFF { self.parts[p].last } else { self.part_get(p, offs).unwrap_or(0) };
                    let sd = &self.data[b as usize];
                    let fad = sector_fad(sd);
                    let (file, chan, sub, ci) = if sd[15] == 2 { (sd[16], sd[17], sd[18], sd[19]) } else { (0, 0, 0, 0) };
                    let st = self.st();
                    self.basic_results(st | (fad >> 16), fad, ((file as u32) << 8) | chan as u32, ((sub as u32) << 8) | ci as u32);
                }
            }
            0x55 => {
                let p = hi2 as usize;
                let offs = cd[1] as u32;
                let sfad = (((cd[2] & 0xFF) as u32) << 16) | cd[3] as u32;
                if p >= NUM_SEL || (offs != 0xFFFF && offs >= self.parts[p].count) || self.parts[p].count == 0 {
                    self.status_results(true, 0);
                } else {
                    let eff = if offs == 0xFFFF { self.parts[p].count - 1 } else { offs };
                    let mut spos = 0xFFFFu16;
                    let mut best = 0u32;
                    let mut made = false;
                    let mut b = self.parts[p].first;
                    let mut counter = 0u32;
                    while b != NONE {
                        if counter >= eff {
                            let fad = sector_fad(&self.data[b as usize]);
                            if fad <= sfad && fad >= best + made as u32 {
                                spos = counter as u16;
                                best = fad;
                                made = true;
                            }
                        }
                        b = self.bufs[b as usize].next;
                        counter += 1;
                    }
                    self.fad_search = (spos, p as u8, best);
                    self.status_results(false, 0);
                    self.eat_then_irq(300, HIRQ_ESEL);
                }
            }
            0x56 => {
                let (spos, pn, fad) = self.fad_search;
                let st = self.st();
                self.basic_results(st, spos as u32, ((pn as u32) << 8) | (fad >> 16), fad);
            }
            0x60 => {
                let g = c0lo as u8;
                let p = (cd[1] >> 8) as u8;
                let bad = |v: u8| v != 0xFF && v > 3;
                if bad(g) || bad(p) {
                    self.status_results(true, 0);
                } else {
                    if g != 0xFF {
                        self.get_sec_len = g;
                    }
                    if p != 0xFF {
                        self.put_sec_len = p;
                    }
                    self.status_results(false, 0);
                    self.trigger_irq(HIRQ_ESEL);
                }
            }
            0x61..=0x63 => {
                let p = hi2 as usize;
                if p >= NUM_SEL {
                    self.status_results(true, 0);
                } else {
                    let cnt = self.parts[p].count as i32;
                    let mut offs = cd[1] as i32;
                    let mut numsec = cd[3] as i32;
                    if offs == 0xFFFF {
                        offs = cnt - 1;
                    }
                    if numsec == 0xFFFF {
                        numsec = cnt - offs;
                    }
                    if (self.dt.active && cmd != 0x62) || numsec <= 0 || offs < 0 || offs + numsec > cnt {
                        self.status_results(false, ST_WAIT);
                    } else {
                        let sb = self.part_get(p, offs as u32).unwrap_or(NONE);
                        if cmd != 0x62 {
                            let mut list = std::mem::take(&mut self.dt.buf_list);
                            list.clear();
                            let mut b = sb;
                            for _ in 0..numsec {
                                let next = self.bufs[b as usize].next;
                                list.push(b);
                                if cmd == 0x63 {
                                    self.part_unlink(p, b);
                                }
                                b = next;
                            }
                            self.status_results(false, ST_DTREQ);
                            self.dt = DataTransfer {
                                active: true,
                                writing: false,
                                need_buf_free: cmd == 0x63,
                                src: DtSrc::Buffers,
                                fnum: 0,
                                buf_list: list,
                                cur_buf: 0,
                                in_offs: 0,
                                in_count: 0,
                                total: 0,
                                prefetch: 5,
                            };
                            self.dt_set_offs_count();
                            self.eat_then_irq(460, HIRQ_DRDY);
                        } else {
                            self.status_results(false, 0);
                            let mut b = sb;
                            for _ in 0..numsec {
                                let next = self.bufs[b as usize].next;
                                self.part_unlink(p, b);
                                self.buf_free(b);
                                b = next;
                            }
                            self.eat_then_irq(485, HIRQ_EHST);
                            self.check_buf_pause_resume();
                        }
                    }
                }
            }
            0x64 => {
                let numsec = cd[3] as u32;
                if hi2 as usize >= NUM_SEL {
                    self.status_results(true, 0);
                } else if numsec == 0 || numsec > self.free_count || self.dt.active {
                    self.status_results(false, ST_WAIT);
                } else {
                    self.filter_disconnect_input(hi2);
                    self.status_results(false, ST_DTREQ);
                    let mut list = std::mem::take(&mut self.dt.buf_list);
                    list.clear();
                    for _ in 0..numsec {
                        list.push(self.buf_alloc(true));
                    }
                    self.dt = DataTransfer {
                        active: true,
                        writing: true,
                        need_buf_free: false,
                        src: DtSrc::Buffers,
                        fnum: hi2,
                        buf_list: list,
                        cur_buf: 0,
                        in_offs: 0,
                        in_count: 0,
                        total: 0,
                        prefetch: 0,
                    };
                    self.dt_set_offs_count();
                    self.eat_then_irq(300, HIRQ_DRDY);
                }
            }
            0x65 | 0x66 => {
                let dst = c0lo as u8;
                let sp = hi2 as usize;
                if sp >= NUM_SEL || dst as usize >= NUM_SEL {
                    self.status_results(true, 0);
                } else {
                    let cnt = self.parts[sp].count as i32;
                    let mut offs = cd[1] as i32;
                    let mut numsec = cd[3] as i32;
                    if offs == 0xFFFF {
                        offs = cnt - 1;
                    }
                    if numsec == 0xFFFF {
                        numsec = cnt - offs;
                    }
                    if self.dt.active || numsec <= 0 || (numsec as u32 > self.free_count && cmd != 0x66) || offs < 0 || offs + numsec > cnt {
                        self.status_results(false, ST_WAIT);
                    } else {
                        self.filter_disconnect_input(dst);
                        let mut b = self.part_get(sp, offs as u32).unwrap_or(NONE);
                        for _ in 0..numsec {
                            let next = self.bufs[b as usize].next;
                            if cmd == 0x66 {
                                self.part_unlink(sp, b);
                                self.filter_buf(dst, b);
                            } else {
                                let nb = self.buf_alloc(false);
                                self.data[nb as usize] = self.data[b as usize];
                                self.filter_buf(dst, nb);
                            }
                            b = next;
                        }
                        self.status_results(false, 0);
                        if self.free_count == 0 {
                            self.trigger_irq(HIRQ_BFUL);
                        }
                        self.eat_then_irq(300, HIRQ_ECPY);
                    }
                }
            }
            0x67 => {
                let st = self.st();
                self.basic_results(st, 0, 0, 0);
            }
            0x70 => {
                let fileid = (((cd[2] & 0xFF) as u32) << 16) | cd[3] as u32;
                let fia = if fileid < 2 { fileid } else { (2 + fileid).wrapping_sub(self.file_info_offs) };
                let mut reject = hi2 as usize >= NUM_SEL;
                if fileid != 0xFFFFFF {
                    if !self.file_info_valid {
                        reject = true;
                    } else if fileid >= 2 && (fileid < self.file_info_offs || fileid >= self.file_info_offs + self.file_info_count) {
                        reject = true;
                    } else if self.file_info[(fia & 0xFF) as usize].attr & 2 == 0 {
                        reject = true;
                    }
                }
                if self.fls_active {
                    self.status_results(false, ST_WAIT);
                } else if reject {
                    self.status_results(true, 0);
                } else if fileid == 0 {
                    self.status_results(false, 0);
                    self.eat_then_irq(400, HIRQ_EFLS);
                } else {
                    self.status_results(false, 0);
                    let fia = if fileid == 0xFFFFFF { 0xFFFFFF } else { fia };
                    self.fls_dir_op(hi2, fia, 2);
                }
            }
            0x71 => {
                let start = ((((cd[2] & 0xFF) as u32) << 16) | cd[3] as u32).max(2);
                if self.fls_active {
                    self.status_results(false, ST_WAIT);
                } else if hi2 as usize >= NUM_SEL || !self.file_info_valid {
                    self.status_results(true, 0);
                } else {
                    self.status_results(false, 0);
                    // Re-read the current directory (FileInfo[0] is ".").
                    self.fls_dir_op(hi2, 0, start);
                }
            }
            0x72 => {
                if self.fls_active {
                    self.status_results(false, ST_WAIT);
                } else if !self.file_info_valid {
                    self.status_results(true, 0);
                } else {
                    let st = self.st();
                    let o = self.file_info_offs;
                    self.basic_results(st, self.file_info_count, ((!self.file_info_more as u32) << 8) | (o >> 16), o);
                }
            }
            0x73 => {
                let fileid = (((cd[2] & 0xFF) as u32) << 16) | cd[3] as u32;
                let mut reject = !self.file_info_valid;
                reject |= fileid != 0xFFFFFF && fileid >= 2 && (fileid < self.file_info_offs || fileid >= self.file_info_offs + self.file_info_count);
                reject |= fileid == 0xFFFFFF && self.file_info_count == 0;
                if self.fls_active || self.dt.active {
                    self.status_results(false, ST_WAIT);
                } else if reject {
                    self.status_results(true, 0);
                } else {
                    let (offs, count) = if fileid == 0xFFFFFF {
                        (6 * 2, 6 * self.file_info_count)
                    } else {
                        let fia = if fileid < 2 { fileid } else { 2 + fileid - self.file_info_offs };
                        (6 * fia, 6)
                    };
                    self.dt_start_special(DtSrc::FileInfo, offs, count);
                    self.basic_results((self.base_status(false, ST_DTREQ) as u32) << 8, count, 0, 0);
                    self.eat_then_irq(128, HIRQ_DRDY);
                }
            }
            0x74 => {
                let offset = (c0lo << 16) | cd[1] as u32;
                let fileid = (((cd[2] & 0xFF) as u32) << 16) | cd[3] as u32;
                if self.fls_active {
                    self.status_results(false, ST_WAIT);
                } else if hi2 as usize >= NUM_SEL || !self.file_info_valid || (fileid >= 2 && (fileid < self.file_info_offs || fileid >= self.file_info_offs + self.file_info_count)) {
                    self.status_results(true, 0);
                } else {
                    self.status_results(false, 0);
                    let p = hi2 as usize;
                    self.part_clear(p);
                    let fia = if fileid < 2 { fileid } else { 2 + fileid - self.file_info_offs };
                    let fi = self.file_info[(fia & 0xFF) as usize];
                    let start = (fi.fad + offset) & 0xFFFFFF;
                    let count = ((fi.size + 2047) >> 11).wrapping_sub(offset);
                    self.set_cd_dev_conn(hi2);
                    self.filters[p].true_conn = hi2;
                    self.filter_set_false_conn(hi2, NONE);
                    let f = &mut self.filters[p];
                    f.fad = start;
                    f.range = count;
                    f.mode = MODE_SEL_FADR | MODE_SEL_FILE;
                    f.file = fi.fnum;
                    f.channel = 0;
                    f.submode = 0;
                    f.submode_mask = 0;
                    f.cinfo = 0;
                    f.cinfo_mask = 0;
                    self.start_seek(0x800000 | start, 0x800000 | ((start + count) & 0x7FFFFF), 0, HIRQ_EFLS, false);
                }
            }
            0x75 => {
                self.status_results(false, 0);
                if self.fls_active {
                    self.fls_active = false;
                }
                self.play_end_irq = 0;
                self.cur_play_end = 0x800000;
                self.cur_play_repeat = 0;
                self.deferred_irq |= HIRQ_EFLS;
            }
            0xE0 => {
                if hi2 as usize >= NUM_SEL {
                    self.status_results(true, 0);
                } else if self.fls_active {
                    self.status_results(false, ST_WAIT);
                } else {
                    self.status_results(false, 0);
                    let audio = self.disc.as_ref().map(|d| d.tracks[0].mode == TrackMode::Audio).unwrap_or(true);
                    if audio {
                        self.auth_type = 1;
                        self.eat_then_irq(200, HIRQ_EFLS);
                    } else {
                        self.fls_auth();
                    }
                }
            }
            0xE1 => {
                if self.fls_active {
                    self.status_results(true, 0);
                } else {
                    let st = self.st();
                    self.basic_results(st, self.auth_type as u32, 0, 0);
                }
            }
            _ => {
                self.results_read = false;
                self.command_pending = false;
            }
        }
    }

    fn remaining_dt_words(&self) -> u32 {
        // Words in sector buffers after the current one (for the FIFO prefetch clamp).
        let n = self.dt.buf_list.len();
        if self.dt.cur_buf + 1 >= n {
            return 0;
        }
        let per = match self.get_sec_len {
            0 => 1024,
            1 => 1168,
            2 => 1170,
            _ => 1176,
        };
        ((n - self.dt.cur_buf - 1) as u32) * per
    }
}
