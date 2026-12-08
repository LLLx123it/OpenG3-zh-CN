// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! Boot persistence: patch the user's own GPS HAL library so the mods start at
//! every boot, with no PC attached.
//!
//! OpenG3 never ships a DJI binary, so it cannot distribute a pre-patched
//! library the way a closed tool would. Instead it extracts the user's own
//! `/vendor/lib64/gps.default.so` at install time and patches it here, in
//! memory, then pushes it back (keeping the pristine original for restore).
//!
//! The patch adds a `DT_INIT` constructor — [`STUB`], a freestanding aarch64
//! blob (source: `goggles/gpshook/openg3_gps_ctor.S`) — to the library. The GPS
//! HAL is loaded early at boot inside `dji_sys` (SELinux domain `dji_services`),
//! so the constructor runs then: it double-forks and execs the boot launcher
//! `/vendor/openg3/openg3_boot.sh`, then returns at once so GPS and `dji_sys`
//! carry on untouched.
//!
//! ELF surgery (the layout is the one proven on this firmware's bionic):
//!   * a spare `PT_NOTE` program header is repurposed into a `PT_LOAD` (R+X)
//!     that maps an appended, page-aligned region holding the stub;
//!   * `.dynamic` is copied into that region with a `DT_INIT` entry pointing at
//!     the stub, and both the `PT_DYNAMIC` header and the `.dynamic` section
//!     header are repointed to the copy (bionic reads it through `PT_DYNAMIC`;
//!     the section header is kept in sync so tools agree).
//!
//! Nothing in the original load segments moves, so every GPS symbol is kept.
//!
//! SAFETY: a corrupt GPS library crash-loops `dji_sys` at boot. The installer
//! only ever patches a copy whose SHA-256 is the known pristine original, and
//! [`patch`] re-parses its own output and refuses to return anything that does
//! not satisfy the invariants. `/vendor` has no dm-verity, so a DJI Assistant
//! reflash is the final recovery net.

/// The injected constructor (assembled from `goggles/gpshook/openg3_gps_ctor.S`;
/// position-independent, no relocations). Regenerate with
/// `goggles/gpshook/build.sh` and paste the bytes if the source changes.
pub const STUB: &[u8] = &[
    0x20, 0x02, 0x80, 0xd2, 0x01, 0x00, 0x80, 0xd2, 0x02, 0x00, 0x80, 0xd2,
    0x03, 0x00, 0x80, 0xd2, 0x04, 0x00, 0x80, 0xd2, 0x88, 0x1b, 0x80, 0xd2,
    0x01, 0x00, 0x00, 0xd4, 0x40, 0x00, 0x00, 0xb4, 0xc0, 0x03, 0x5f, 0xd6,
    0x20, 0x02, 0x80, 0xd2, 0x01, 0x00, 0x80, 0xd2, 0x02, 0x00, 0x80, 0xd2,
    0x03, 0x00, 0x80, 0xd2, 0x04, 0x00, 0x80, 0xd2, 0x88, 0x1b, 0x80, 0xd2,
    0x01, 0x00, 0x00, 0xd4, 0x80, 0x00, 0x00, 0xb4, 0x00, 0x00, 0x80, 0xd2,
    0xa8, 0x0b, 0x80, 0xd2, 0x01, 0x00, 0x00, 0xd4, 0x60, 0x0c, 0x80, 0x92,
    0xc1, 0x03, 0x00, 0x10, 0x22, 0x00, 0x80, 0xd2, 0x03, 0x00, 0x80, 0xd2,
    0x08, 0x07, 0x80, 0xd2, 0x01, 0x00, 0x00, 0xd4, 0x1f, 0x00, 0x00, 0xf1,
    0x4b, 0x01, 0x00, 0x54, 0xe9, 0x03, 0x00, 0xaa, 0xe0, 0x03, 0x09, 0xaa,
    0xe1, 0x02, 0x00, 0x50, 0x42, 0x05, 0x80, 0xd2, 0x08, 0x08, 0x80, 0xd2,
    0x01, 0x00, 0x00, 0xd4, 0xe0, 0x03, 0x09, 0xaa, 0x28, 0x07, 0x80, 0xd2,
    0x01, 0x00, 0x00, 0xd4, 0x6a, 0x03, 0x00, 0x10, 0xcb, 0x03, 0x00, 0x50,
    0xff, 0x83, 0x00, 0xd1, 0xea, 0x03, 0x00, 0xf9, 0xeb, 0x07, 0x00, 0xf9,
    0xff, 0x0b, 0x00, 0xf9, 0xa0, 0x02, 0x00, 0x70, 0xe1, 0x03, 0x00, 0x91,
    0x02, 0x00, 0x80, 0xd2, 0xa8, 0x1b, 0x80, 0xd2, 0x01, 0x00, 0x00, 0xd4,
    0x20, 0x00, 0x80, 0xd2, 0xa8, 0x0b, 0x80, 0xd2, 0x01, 0x00, 0x00, 0xd4,
    0x2f, 0x64, 0x65, 0x76, 0x2f, 0x6b, 0x6d, 0x73, 0x67, 0x00, 0x5b, 0x4f,
    0x50, 0x45, 0x4e, 0x47, 0x33, 0x43, 0x54, 0x4f, 0x52, 0x5d, 0x20, 0x67,
    0x70, 0x73, 0x2e, 0x64, 0x65, 0x66, 0x61, 0x75, 0x6c, 0x74, 0x2e, 0x73,
    0x6f, 0x20, 0x44, 0x54, 0x5f, 0x49, 0x4e, 0x49, 0x54, 0x20, 0x66, 0x69,
    0x72, 0x65, 0x64, 0x0a, 0x73, 0x68, 0x00, 0x2f, 0x73, 0x79, 0x73, 0x74,
    0x65, 0x6d, 0x2f, 0x62, 0x69, 0x6e, 0x2f, 0x73, 0x68, 0x00, 0x2f, 0x76,
    0x65, 0x6e, 0x64, 0x6f, 0x72, 0x2f, 0x6f, 0x70, 0x65, 0x6e, 0x67, 0x33,
    0x2f, 0x6f, 0x70, 0x65, 0x6e, 0x67, 0x33, 0x5f, 0x62, 0x6f, 0x6f, 0x74,
    0x2e, 0x73, 0x68, 0x00,
];

/// The boot launcher the stub execs (baked into [`STUB`] at this path).
pub const BOOT_SH_DEST: &str = "/vendor/openg3/openg3_boot.sh";

const EM_AARCH64: u16 = 183;
const ET_DYN: u16 = 3;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_NOTE: u32 = 4;
const PF_R_X: u32 = 5;
const DT_NULL: i64 = 0;
const DT_INIT: i64 = 12;
const DT_INIT_ARRAY: i64 = 25;
const PAGE: usize = 0x1000;
const PHENTSIZE: usize = 56;
const SHENTSIZE: usize = 64;

fn rd_u16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}
fn rd_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn rd_u64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
fn wr_u32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn wr_u64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}
fn align_up(n: usize, a: usize) -> usize {
    n.div_ceil(a) * a
}

// Program-header field offsets (Elf64_Phdr), relative to the entry.
const PH_TYPE: usize = 0;
const PH_FLAGS: usize = 4;
const PH_OFFSET: usize = 8;
const PH_VADDR: usize = 16;
const PH_PADDR: usize = 24;
const PH_FILESZ: usize = 32;
const PH_MEMSZ: usize = 40;
const PH_ALIGN: usize = 48;
// Section-header field offsets (Elf64_Shdr) we touch.
const SH_ADDR: usize = 16;
const SH_OFFSET: usize = 24;
const SH_SIZE: usize = 32;

/// Patch a pristine aarch64 `gps.default.so` so it runs [`STUB`] at load (a
/// `DT_INIT` constructor). Returns the patched library. The input is not
/// modified. Errors describe exactly what did not fit the expected shape, and
/// the function refuses to return a library that fails its own re-parse.
pub fn patch(orig: &[u8]) -> Result<Vec<u8>, String> {
    if orig.len() < 64 || &orig[..4] != b"\x7fELF" || orig[4] != 2 || orig[5] != 1 {
        return Err("not a little-endian ELF64".into());
    }
    if rd_u16(orig, 18) != EM_AARCH64 {
        return Err("not an aarch64 object".into());
    }
    if rd_u16(orig, 16) != ET_DYN {
        return Err("not a shared object (ET_DYN)".into());
    }
    let phoff = rd_u64(orig, 32) as usize;
    let phnum = rd_u16(orig, 56) as usize;
    let phentsize = rd_u16(orig, 54) as usize;
    let shoff = rd_u64(orig, 40) as usize;
    let shnum = rd_u16(orig, 60) as usize;
    let shentsize = rd_u16(orig, 58) as usize;
    if phentsize != PHENTSIZE || shentsize != SHENTSIZE {
        return Err("unexpected ELF entry sizes".into());
    }
    if phoff + phnum * PHENTSIZE > orig.len() || shoff + shnum * SHENTSIZE > orig.len() {
        return Err("header tables out of range".into());
    }

    // Locate the program headers we need.
    let ph = |i: usize| phoff + i * PHENTSIZE;
    let mut note_idx = None;
    let mut dyn_idx = None;
    for i in 0..phnum {
        match rd_u32(orig, ph(i) + PH_TYPE) {
            PT_NOTE if note_idx.is_none() => note_idx = Some(i),
            PT_DYNAMIC => dyn_idx = Some(i),
            PT_LOAD => {
                // refuse a library already carrying our high segment (patched)
                if rd_u64(orig, ph(i) + PH_VADDR) as usize >= align_up(orig.len(), PAGE) {
                    return Err("library already has an appended load segment (already patched?)".into());
                }
            }
            _ => {}
        }
    }
    let note_idx = note_idx.ok_or("no PT_NOTE program header to repurpose")?;
    let dyn_idx = dyn_idx.ok_or("no PT_DYNAMIC program header")?;

    let dyn_off = rd_u64(orig, ph(dyn_idx) + PH_OFFSET) as usize;
    let dyn_filesz = rd_u64(orig, ph(dyn_idx) + PH_FILESZ) as usize;
    if dyn_off + dyn_filesz > orig.len() {
        return Err(".dynamic out of range".into());
    }

    // Read .dynamic entries up to the terminating DT_NULL.
    let mut entries: Vec<(i64, u64)> = Vec::new();
    let mut i = 0;
    while i + 16 <= dyn_filesz {
        let tag = i64::from_le_bytes(orig[dyn_off + i..dyn_off + i + 8].try_into().unwrap());
        let val = rd_u64(orig, dyn_off + i + 8);
        if tag == DT_NULL {
            break;
        }
        entries.push((tag, val));
        i += 16;
    }
    if entries.is_empty() {
        return Err(".dynamic is empty".into());
    }

    // Find the matching .dynamic section header (by address) to keep in sync.
    let dyn_vaddr = rd_u64(orig, ph(dyn_idx) + PH_VADDR);
    let sh = |i: usize| shoff + i * SHENTSIZE;
    let sec_idx = (0..shnum)
        .find(|&i| rd_u64(orig, sh(i) + SH_ADDR) == dyn_vaddr && rd_u64(orig, sh(i) + SH_SIZE) as usize == dyn_filesz)
        .ok_or("no .dynamic section header matching PT_DYNAMIC")?;

    // Layout of the appended, page-aligned region: stub, then the new .dynamic.
    let seg_base = align_up(orig.len(), PAGE);
    let new_dyn_off = seg_base + align_up(STUB.len(), 8);
    let stub_vaddr = seg_base as u64;

    // Rebuild .dynamic: existing entries (repointing DT_INIT if present, else
    // adding it) + a single DT_NULL terminator.
    let mut had_init = false;
    for e in &mut entries {
        if e.0 == DT_INIT {
            e.1 = stub_vaddr;
            had_init = true;
        } else if e.0 == DT_INIT_ARRAY {
            // our DT_INIT still runs (bionic calls DT_INIT before the array);
            // nothing to change, we just add DT_INIT below.
        }
    }
    if !had_init {
        entries.push((DT_INIT, stub_vaddr));
    }
    let mut new_dyn = Vec::with_capacity((entries.len() + 1) * 16);
    for (tag, val) in &entries {
        new_dyn.extend_from_slice(&tag.to_le_bytes());
        new_dyn.extend_from_slice(&val.to_le_bytes());
    }
    new_dyn.extend_from_slice(&DT_NULL.to_le_bytes());
    new_dyn.extend_from_slice(&0u64.to_le_bytes());
    let new_dyn_size = new_dyn.len();
    let seg_extent = (new_dyn_off - seg_base) + new_dyn_size;

    // Assemble the output.
    let mut out = orig.to_vec();
    out.resize(seg_base, 0); // orig.len()..seg_base is zero padding
    out.extend_from_slice(STUB);
    out.resize(new_dyn_off, 0); // pad stub -> .dynamic alignment
    out.extend_from_slice(&new_dyn);

    // Repurpose PT_NOTE -> PT_LOAD (R+X) mapping the appended region.
    let n = ph(note_idx);
    wr_u32(&mut out, n + PH_TYPE, PT_LOAD);
    wr_u32(&mut out, n + PH_FLAGS, PF_R_X);
    wr_u64(&mut out, n + PH_OFFSET, seg_base as u64);
    wr_u64(&mut out, n + PH_VADDR, seg_base as u64);
    wr_u64(&mut out, n + PH_PADDR, seg_base as u64);
    wr_u64(&mut out, n + PH_FILESZ, seg_extent as u64);
    wr_u64(&mut out, n + PH_MEMSZ, seg_extent as u64);
    wr_u64(&mut out, n + PH_ALIGN, PAGE as u64);

    // Repoint PT_DYNAMIC and the .dynamic section header at the copy.
    let dp = ph(dyn_idx);
    wr_u64(&mut out, dp + PH_OFFSET, new_dyn_off as u64);
    wr_u64(&mut out, dp + PH_VADDR, new_dyn_off as u64);
    wr_u64(&mut out, dp + PH_PADDR, new_dyn_off as u64);
    wr_u64(&mut out, dp + PH_FILESZ, new_dyn_size as u64);
    wr_u64(&mut out, dp + PH_MEMSZ, new_dyn_size as u64);
    let sp = sh(sec_idx);
    wr_u64(&mut out, sp + SH_ADDR, new_dyn_off as u64);
    wr_u64(&mut out, sp + SH_OFFSET, new_dyn_off as u64);
    wr_u64(&mut out, sp + SH_SIZE, new_dyn_size as u64);

    verify(&out, stub_vaddr)?;
    Ok(out)
}

/// Re-parse the patched library and confirm the invariants a bootable result
/// must satisfy. A failure here means the patcher is wrong — never ship it.
fn verify(out: &[u8], stub_vaddr: u64) -> Result<(), String> {
    let phoff = rd_u64(out, 32) as usize;
    let phnum = rd_u16(out, 56) as usize;
    let ph = |i: usize| phoff + i * PHENTSIZE;

    // a PT_LOAD (R+X) must cover [stub_vaddr, stub_vaddr+STUB.len())
    let covers = (0..phnum).any(|i| {
        let o = ph(i);
        rd_u32(out, o + PH_TYPE) == PT_LOAD
            && rd_u32(out, o + PH_FLAGS) == PF_R_X
            && rd_u64(out, o + PH_VADDR) == stub_vaddr
            && rd_u64(out, o + PH_FILESZ) >= STUB.len() as u64
    });
    if !covers {
        return Err("verify: no R+X load segment covers the stub".into());
    }
    // the stub bytes are actually at that file offset
    if out.get(stub_vaddr as usize..stub_vaddr as usize + STUB.len()) != Some(STUB) {
        return Err("verify: stub bytes not at the mapped offset".into());
    }
    // PT_DYNAMIC resolves and carries DT_INIT == stub_vaddr, ending in DT_NULL
    let dyn_idx = (0..phnum)
        .find(|&i| rd_u32(out, ph(i) + PH_TYPE) == PT_DYNAMIC)
        .ok_or("verify: PT_DYNAMIC lost")?;
    let doff = rd_u64(out, ph(dyn_idx) + PH_OFFSET) as usize;
    let dsz = rd_u64(out, ph(dyn_idx) + PH_FILESZ) as usize;
    if doff + dsz > out.len() {
        return Err("verify: .dynamic out of range".into());
    }
    let mut init_ok = false;
    let mut terminated = false;
    let mut i = 0;
    while i + 16 <= dsz {
        let tag = i64::from_le_bytes(out[doff + i..doff + i + 8].try_into().unwrap());
        let val = rd_u64(out, doff + i + 8);
        if tag == DT_INIT && val == stub_vaddr {
            init_ok = true;
        }
        if tag == DT_NULL {
            terminated = true;
            break;
        }
        i += 16;
    }
    if !init_ok {
        return Err("verify: DT_INIT does not point at the stub".into());
    }
    if !terminated {
        return Err("verify: .dynamic is not DT_NULL-terminated".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal but structurally real aarch64 ET_DYN with one PT_LOAD, one
    /// PT_NOTE and one PT_DYNAMIC (+ a matching .dynamic section header), so the
    /// patcher can be exercised without shipping any vendor binary.
    fn synthetic() -> Vec<u8> {
        let phnum = 3usize;
        let phoff = 64usize;
        let dyn_foff = phoff + phnum * PHENTSIZE; // .dynamic right after PHs
        let dynv = [
            (1i64, 0x10u64), // DT_NEEDED
            (DT_NULL, 0),    // terminator
        ];
        let dyn_bytes: Vec<u8> = dynv.iter().flat_map(|(t, v)| {
            t.to_le_bytes().into_iter().chain(v.to_le_bytes())
        }).collect();
        let shoff = align_up(dyn_foff + dyn_bytes.len(), 8);
        let shnum = 1usize;
        let total = shoff + shnum * SHENTSIZE;
        let mut b = vec![0u8; total];
        b[..4].copy_from_slice(b"\x7fELF");
        b[4] = 2; // ELFCLASS64
        b[5] = 1; // little-endian
        b[6] = 1; // version
        wr_u32(&mut b, 16, ET_DYN as u32); // e_type (u16, high bytes zero)
        b[18..20].copy_from_slice(&EM_AARCH64.to_le_bytes());
        wr_u64(&mut b, 32, phoff as u64);
        wr_u64(&mut b, 40, shoff as u64);
        b[54..56].copy_from_slice(&(PHENTSIZE as u16).to_le_bytes());
        b[56..58].copy_from_slice(&(phnum as u16).to_le_bytes());
        b[58..60].copy_from_slice(&(SHENTSIZE as u16).to_le_bytes());
        b[60..62].copy_from_slice(&(shnum as u16).to_le_bytes());
        // PH0: PT_LOAD R-X, maps the whole file at vaddr 0
        let p0 = phoff;
        wr_u32(&mut b, p0 + PH_TYPE, PT_LOAD);
        wr_u32(&mut b, p0 + PH_FLAGS, PF_R_X);
        wr_u64(&mut b, p0 + PH_FILESZ, total as u64);
        wr_u64(&mut b, p0 + PH_MEMSZ, total as u64);
        wr_u64(&mut b, p0 + PH_ALIGN, PAGE as u64);
        // PH1: PT_NOTE (spare, to be repurposed)
        let p1 = phoff + PHENTSIZE;
        wr_u32(&mut b, p1 + PH_TYPE, PT_NOTE);
        wr_u32(&mut b, p1 + PH_FLAGS, 4);
        wr_u64(&mut b, p1 + PH_OFFSET, 0x80);
        wr_u64(&mut b, p1 + PH_VADDR, 0x80);
        wr_u64(&mut b, p1 + PH_FILESZ, 0x20);
        wr_u64(&mut b, p1 + PH_MEMSZ, 0x20);
        // PH2: PT_DYNAMIC
        let p2 = phoff + 2 * PHENTSIZE;
        wr_u32(&mut b, p2 + PH_TYPE, PT_DYNAMIC);
        wr_u32(&mut b, p2 + PH_FLAGS, 6);
        wr_u64(&mut b, p2 + PH_OFFSET, dyn_foff as u64);
        wr_u64(&mut b, p2 + PH_VADDR, dyn_foff as u64);
        wr_u64(&mut b, p2 + PH_FILESZ, dyn_bytes.len() as u64);
        wr_u64(&mut b, p2 + PH_MEMSZ, dyn_bytes.len() as u64);
        wr_u64(&mut b, p2 + PH_ALIGN, 8);
        b[dyn_foff..dyn_foff + dyn_bytes.len()].copy_from_slice(&dyn_bytes);
        // section header 0: the .dynamic section, matching PT_DYNAMIC
        let s0 = shoff;
        wr_u64(&mut b, s0 + SH_ADDR, dyn_foff as u64);
        wr_u64(&mut b, s0 + SH_OFFSET, dyn_foff as u64);
        wr_u64(&mut b, s0 + SH_SIZE, dyn_bytes.len() as u64);
        b
    }

    #[test]
    fn patches_a_synthetic_object() {
        let orig = synthetic();
        let out = patch(&orig).unwrap();
        // grew by at least a page (appended region) and verify() passed inside patch()
        assert!(out.len() > orig.len());
        let seg_base = align_up(orig.len(), PAGE);
        assert_eq!(&out[seg_base..seg_base + STUB.len()], STUB);
        // the DT_INIT points at seg_base
        let phoff = rd_u64(&out, 32) as usize;
        let phnum = rd_u16(&out, 56) as usize;
        let dyn_idx = (0..phnum).find(|&i| rd_u32(&out, phoff + i * PHENTSIZE + PH_TYPE) == PT_DYNAMIC).unwrap();
        let doff = rd_u64(&out, phoff + dyn_idx * PHENTSIZE + PH_OFFSET) as usize;
        let mut found = false;
        let mut i = 0;
        loop {
            let tag = i64::from_le_bytes(out[doff + i..doff + i + 8].try_into().unwrap());
            let val = rd_u64(&out, doff + i + 8);
            if tag == DT_INIT {
                assert_eq!(val, seg_base as u64);
                found = true;
            }
            if tag == DT_NULL {
                break;
            }
            i += 16;
        }
        assert!(found, "DT_INIT added");
    }

    #[test]
    fn refuses_double_patch() {
        let out = patch(&synthetic()).unwrap();
        // patching the result must be refused (appended load segment present)
        assert!(patch(&out).is_err());
    }

    #[test]
    fn rejects_non_elf() {
        assert!(patch(b"not an elf at all................").is_err());
    }

    #[test]
    fn stub_carries_the_boot_path() {
        let needle = BOOT_SH_DEST.as_bytes();
        assert!(STUB.windows(needle.len()).any(|w| w == needle), "stub must exec {BOOT_SH_DEST}");
    }

    /// Validate the patcher against a real, device-extracted `gps.default.so`
    /// (never committed). Set `OPENG3_GPS_ORIG` to the pristine library; set
    /// `OPENG3_GPS_OUT` to write the patched result for inspection. Ignored by
    /// default so CI needs no vendor binary.
    #[test]
    #[ignore = "needs a device gps.default.so via OPENG3_GPS_ORIG"]
    fn patch_a_real_gps_library() {
        let path = std::env::var("OPENG3_GPS_ORIG").expect("set OPENG3_GPS_ORIG");
        let orig = std::fs::read(&path).expect("read original");
        let out = patch(&orig).expect("patch");
        eprintln!("orig {} -> patched {} bytes (+{})", orig.len(), out.len(), out.len() - orig.len());
        if let Ok(dst) = std::env::var("OPENG3_GPS_OUT") {
            std::fs::write(&dst, &out).expect("write output");
            eprintln!("wrote {dst}");
        }
    }
}
