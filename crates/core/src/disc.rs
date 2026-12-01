//! Disc image access: ISO (2048-byte sectors), raw BIN and BIN/CUE (multi-file,
//! audio tracks, pregaps). Sectors are read lazily from disk.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const RAW_SECTOR: usize = 2352;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackMode {
    Audio,
    Mode1,
    Mode2,
}

#[derive(Clone, Debug)]
pub struct Track {
    pub number: u8,
    pub mode: TrackMode,
    /// Control/ADR byte as reported in the TOC.
    pub ctrl_adr: u8,
    /// FAD of INDEX 01.
    pub start_fad: u32,
    /// FAD one past the last sector of this track.
    pub end_fad: u32,
    file: usize,
    /// FAD that corresponds to byte 0 of the file.
    file_base_fad: u32,
    sector_size: u32,
}

pub struct Disc {
    files: Vec<File>,
    pub tracks: Vec<Track>,
    pub leadout_fad: u32,
}

#[derive(Debug)]
pub enum DiscError {
    Io(std::io::Error),
    Parse(String),
}

impl std::fmt::Display for DiscError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DiscError::Io(e) => write!(f, "I/O error: {e}"),
            DiscError::Parse(s) => write!(f, "invalid disc image: {s}"),
        }
    }
}

impl std::error::Error for DiscError {}

impl From<std::io::Error> for DiscError {
    fn from(e: std::io::Error) -> Self {
        DiscError::Io(e)
    }
}

fn bcd(v: u32) -> u8 {
    (((v / 10) << 4) | (v % 10)) as u8
}

fn parse_msf(s: &str) -> Option<u32> {
    let mut it = s.split(':').map(|p| p.trim().parse::<u32>().ok());
    let m = it.next()??;
    let sec = it.next()??;
    let f = it.next()??;
    Some((m * 60 + sec) * 75 + f)
}

fn unquote(s: &str) -> (String, &str) {
    let s = s.trim_start();
    if let Some(rest) = s.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return (rest[..end].to_string(), &rest[end + 1..]);
        }
    }
    match s.rsplit_once(' ') {
        Some((a, b)) => (a.to_string(), b),
        None => (s.to_string(), ""),
    }
}

impl Disc {
    pub fn open(path: &Path) -> Result<Disc, DiscError> {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        match ext.as_str() {
            "cue" => Self::open_cue(path),
            _ => Self::open_single(path),
        }
    }

    fn open_single(path: &Path) -> Result<Disc, DiscError> {
        let f = File::open(path)?;
        let len = f.metadata()?.len();
        let mut f2 = f;
        let sector_size = if len % 2352 == 0 && Self::has_sync(&mut f2)? { 2352 } else { 2048 };
        let sectors = (len / sector_size as u64) as u32;
        let track = Track {
            number: 1,
            mode: TrackMode::Mode1,
            ctrl_adr: 0x41,
            start_fad: 150,
            end_fad: 150 + sectors,
            file: 0,
            file_base_fad: 150,
            sector_size,
        };
        Ok(Disc { files: vec![f2], tracks: vec![track], leadout_fad: 150 + sectors })
    }

    fn has_sync(f: &mut File) -> Result<bool, DiscError> {
        let mut b = [0u8; 12];
        f.seek(SeekFrom::Start(0))?;
        if f.read_exact(&mut b).is_err() {
            return Ok(false);
        }
        Ok(b == [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0])
    }

    fn open_cue(path: &Path) -> Result<Disc, DiscError> {
        let text = std::fs::read_to_string(path)?;
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();

        struct PTrack {
            number: u8,
            mode: TrackMode,
            sector_size: u32,
            file: usize,
            index0: Option<u32>,
            index1: Option<u32>,
            pregap: u32,
        }
        let mut file_paths: Vec<PathBuf> = Vec::new();
        let mut ptracks: Vec<PTrack> = Vec::new();

        for line in text.lines() {
            let line = line.trim();
            let (kw, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            match kw.to_ascii_uppercase().as_str() {
                "FILE" => {
                    let (name, _) = unquote(rest);
                    let mut p = dir.join(&name);
                    if !p.exists() {
                        // Try case-insensitive match (common on Linux/Android).
                        if let Ok(rd) = std::fs::read_dir(&dir) {
                            for e in rd.flatten() {
                                if e.file_name().to_string_lossy().eq_ignore_ascii_case(&name) {
                                    p = e.path();
                                }
                            }
                        }
                    }
                    file_paths.push(p);
                }
                "TRACK" => {
                    let mut it = rest.split_whitespace();
                    let num: u8 = it.next().and_then(|s| s.parse().ok()).ok_or_else(|| DiscError::Parse("bad TRACK".into()))?;
                    let ty = it.next().unwrap_or("").to_ascii_uppercase();
                    let (mode, ss) = match ty.as_str() {
                        "AUDIO" => (TrackMode::Audio, 2352),
                        "MODE1/2048" => (TrackMode::Mode1, 2048),
                        "MODE1/2352" => (TrackMode::Mode1, 2352),
                        "MODE2/2336" => (TrackMode::Mode2, 2336),
                        "MODE2/2352" => (TrackMode::Mode2, 2352),
                        _ => return Err(DiscError::Parse(format!("unsupported track type {ty}"))),
                    };
                    if file_paths.is_empty() {
                        return Err(DiscError::Parse("TRACK before FILE".into()));
                    }
                    ptracks.push(PTrack { number: num, mode, sector_size: ss, file: file_paths.len() - 1, index0: None, index1: None, pregap: 0 });
                }
                "INDEX" => {
                    let mut it = rest.split_whitespace();
                    let idx: u32 = it.next().and_then(|s| s.parse().ok()).unwrap_or(1);
                    let pos = it.next().and_then(parse_msf).ok_or_else(|| DiscError::Parse("bad INDEX".into()))?;
                    if let Some(t) = ptracks.last_mut() {
                        match idx {
                            0 => t.index0 = Some(pos),
                            1 => t.index1 = Some(pos),
                            _ => {}
                        }
                    }
                }
                "PREGAP" => {
                    if let (Some(t), Some(p)) = (ptracks.last_mut(), parse_msf(rest.trim())) {
                        t.pregap = p;
                    }
                }
                _ => {}
            }
        }
        if ptracks.is_empty() {
            return Err(DiscError::Parse("no tracks".into()));
        }

        let mut files = Vec::new();
        let mut file_sizes = Vec::new();
        for p in &file_paths {
            let f = File::open(p).map_err(|e| DiscError::Parse(format!("{}: {e}", p.display())))?;
            file_sizes.push(f.metadata()?.len());
            files.push(f);
        }

        let mut tracks: Vec<Track> = Vec::new();
        let mut fad: u32 = 150;
        let mut cur_file = usize::MAX;
        let mut file_base = 0u32;
        let mut shift = 0u32;
        for (i, t) in ptracks.iter().enumerate() {
            if t.file != cur_file {
                if cur_file != usize::MAX {
                    // Previous file ended: advance FAD by its length.
                    let prev = tracks.last().unwrap();
                    let len = (file_sizes[cur_file] / prev.sector_size as u64) as u32;
                    fad = prev.file_base_fad + len;
                }
                cur_file = t.file;
                shift = 0;
                file_base = fad;
            }
            shift += t.pregap;
            let idx1 = t.index1.unwrap_or(t.index0.unwrap_or(0));
            let start = file_base + idx1 + shift;
            tracks.push(Track {
                number: t.number,
                mode: t.mode,
                ctrl_adr: if t.mode == TrackMode::Audio { 0x01 } else { 0x41 },
                start_fad: start,
                end_fad: 0,
                file: t.file,
                file_base_fad: file_base + shift,
                sector_size: t.sector_size,
            });
            let _ = i;
        }
        // Compute track ends.
        for i in 0..tracks.len() {
            let end = if i + 1 < tracks.len() {
                let next = &ptracks[i + 1];
                if next.file == tracks[i].file {
                    let n_idx = next.index0.or(next.index1).unwrap_or(0);
                    tracks[i].file_base_fad + n_idx
                } else {
                    tracks[i].file_base_fad + (file_sizes[tracks[i].file] / tracks[i].sector_size as u64) as u32
                }
            } else {
                tracks[i].file_base_fad + (file_sizes[tracks[i].file] / tracks[i].sector_size as u64) as u32
            };
            tracks[i].end_fad = end.max(tracks[i].start_fad);
        }
        let leadout = tracks.last().map(|t| t.end_fad).unwrap_or(150);
        Ok(Disc { files, tracks, leadout_fad: leadout })
    }

    pub fn track_for_fad(&self, fad: u32) -> Option<&Track> {
        let mut found = None;
        for t in &self.tracks {
            if fad >= t.file_base_fad.min(t.start_fad) && fad < t.end_fad.max(t.start_fad + 1) {
                found = Some(t);
            }
            if fad < t.start_fad && found.is_some() {
                break;
            }
        }
        found.or_else(|| self.tracks.iter().rev().find(|t| fad >= t.start_fad))
    }

    pub fn track_index_for_fad(&self, fad: u32) -> usize {
        let mut idx = 0;
        for (i, t) in self.tracks.iter().enumerate() {
            if fad >= t.start_fad {
                idx = i;
            }
        }
        idx
    }

    /// Read a full 2352-byte raw sector. Returns false when the sector is
    /// outside the image (buffer is then zero-filled).
    pub fn read_raw(&mut self, fad: u32, out: &mut [u8; RAW_SECTOR]) -> bool {
        let ti = self.track_index_for_fad(fad);
        let t = match self.tracks.get(ti) {
            Some(t) => t.clone(),
            None => {
                out.fill(0);
                return false;
            }
        };
        if fad < t.file_base_fad || fad >= self.leadout_fad {
            out.fill(0);
            return false;
        }
        let off = (fad - t.file_base_fad) as u64 * t.sector_size as u64;
        let f = &mut self.files[t.file];
        let ok = match t.sector_size {
            2352 => f.seek(SeekFrom::Start(off)).and_then(|_| f.read_exact(&mut out[..])).is_ok(),
            2336 => {
                Self::write_header(out, fad, 2);
                f.seek(SeekFrom::Start(off)).and_then(|_| f.read_exact(&mut out[16..])).is_ok()
            }
            _ => {
                Self::write_header(out, fad, 1);
                out[2064..].fill(0);
                f.seek(SeekFrom::Start(off)).and_then(|_| f.read_exact(&mut out[16..2064])).is_ok()
            }
        };
        if !ok {
            out.fill(0);
        }
        ok
    }

    fn write_header(out: &mut [u8; RAW_SECTOR], fad: u32, mode: u8) {
        out[0] = 0;
        out[1..11].fill(0xFF);
        out[11] = 0;
        out[12] = bcd(fad / (75 * 60));
        out[13] = bcd((fad / 75) % 60);
        out[14] = bcd(fad % 75);
        out[15] = mode;
    }

    pub fn first_track(&self) -> u8 {
        self.tracks.first().map(|t| t.number).unwrap_or(1)
    }

    pub fn last_track(&self) -> u8 {
        self.tracks.last().map(|t| t.number).unwrap_or(1)
    }
}
