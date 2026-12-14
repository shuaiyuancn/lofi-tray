//! Embeds `assets/lofi-tray.ico` as the exe icon.
//!
//! The COFF object is written here directly because the usual route needs `rc.exe` or `windres`,
//! and rustup's GNU toolchain ships neither. Both the GNU and MSVC linkers accept the object.

use std::path::PathBuf;
use std::{env, fs};

const ICON_PATH: &str = "assets/lofi-tray.ico";
const RT_ICON: u32 = 3;
const RT_GROUP_ICON: u32 = 14;
const LANG_EN_US: u32 = 0x0409;
const SUBDIRECTORY: u32 = 0x8000_0000;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON_PATH}");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // (COFF machine type, "address relative to image base" relocation type)
    let (machine, reloc_type) = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => (0x8664, 3),
        Ok("aarch64") => (0xAA64, 2),
        Ok("x86") => (0x014C, 7),
        _ => return,
    };

    let ico = fs::read(ICON_PATH).expect("read icon");
    let (section, relocs) = resource_section(&ico);
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("icon.o");
    fs::write(&out, coff_object(machine, reloc_type, &section, &relocs)).expect("write icon.o");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

fn push16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn push32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// Resource directory header followed by its entries, all identified by number.
fn push_directory(v: &mut Vec<u8>, entries: &[(u32, u32)]) {
    v.extend_from_slice(&[0; 14]);
    push16(v, entries.len() as u16);
    for &(id, offset) in entries {
        push32(v, id);
        push32(v, offset);
    }
}

/// Builds the `.rsrc` contents and the offsets of the fields that need relocating.
fn resource_section(ico: &[u8]) -> (Vec<u8>, Vec<u32>) {
    let u16_at = |o: usize| u16::from_le_bytes(ico[o..o + 2].try_into().unwrap());
    let u32_at = |o: usize| u32::from_le_bytes(ico[o..o + 4].try_into().unwrap()) as usize;
    assert_eq!((u16_at(0), u16_at(2)), (0, 1), "not an .ico file");
    let count = u16_at(4) as usize;

    // The group is the .ico header with each image's file offset replaced by its resource id.
    let mut group = ico[..6].to_vec();
    let mut blobs: Vec<&[u8]> = Vec::new();
    for i in 0..count {
        let e = 6 + i * 16;
        group.extend_from_slice(&ico[e..e + 12]);
        push16(&mut group, i as u16 + 1);
        let start = u32_at(e + 12);
        blobs.push(&ico[start..start + u32_at(e + 8)]);
    }
    blobs.push(&group);

    // Layout: root, the two type directories, one language directory per blob, data entries, data.
    let dir_size = |entries: usize| 16 + 8 * entries as u32;
    let icons_dir = dir_size(2);
    let group_dir = icons_dir + dir_size(count);
    let lang_dirs = group_dir + dir_size(1);
    let data_entries = lang_dirs + dir_size(1) * blobs.len() as u32;
    let lang_dir = |i: usize| SUBDIRECTORY | (lang_dirs + dir_size(1) * i as u32);

    let mut v = Vec::new();
    push_directory(
        &mut v,
        &[
            (RT_ICON, SUBDIRECTORY | icons_dir),
            (RT_GROUP_ICON, SUBDIRECTORY | group_dir),
        ],
    );
    let icons: Vec<_> = (0..count).map(|i| (i as u32 + 1, lang_dir(i))).collect();
    push_directory(&mut v, &icons);
    push_directory(&mut v, &[(1, lang_dir(count))]);
    for i in 0..blobs.len() as u32 {
        push_directory(&mut v, &[(LANG_EN_US, data_entries + 16 * i)]);
    }

    let mut relocs = Vec::new();
    let mut data_offset = (data_entries + 16 * blobs.len() as u32).next_multiple_of(8);
    for blob in &blobs {
        relocs.push(v.len() as u32);
        push32(&mut v, data_offset);
        push32(&mut v, blob.len() as u32);
        v.extend_from_slice(&[0; 8]); // code page, reserved
        data_offset = (data_offset + blob.len() as u32).next_multiple_of(8);
    }
    for blob in &blobs {
        v.resize(v.len().next_multiple_of(8), 0);
        v.extend_from_slice(blob);
    }
    v.resize(v.len().next_multiple_of(8), 0);
    (v, relocs)
}

/// Wraps the section in a COFF object with one section and one symbol that relocations refer to.
fn coff_object(machine: u16, reloc_type: u16, section: &[u8], relocs: &[u32]) -> Vec<u8> {
    const HEADERS: u32 = 20 + 40;
    let relocs_at = HEADERS + section.len() as u32;
    let symbols_at = relocs_at + 10 * relocs.len() as u32;

    let mut v = Vec::new();
    // File header
    push16(&mut v, machine);
    push16(&mut v, 1); // sections
    push32(&mut v, 0); // timestamp, zero keeps builds reproducible
    push32(&mut v, symbols_at);
    push32(&mut v, 1); // symbols
    push32(&mut v, 0); // optional header size, characteristics
    // Section header
    v.extend_from_slice(b".rsrc\0\0\0");
    push32(&mut v, 0); // virtual size
    push32(&mut v, 0); // virtual address
    push32(&mut v, section.len() as u32);
    push32(&mut v, HEADERS);
    push32(&mut v, relocs_at);
    push32(&mut v, 0); // line numbers
    push16(&mut v, relocs.len() as u16);
    push16(&mut v, 0);
    push32(&mut v, 0x4040_0040); // initialised data, 8-byte aligned, readable

    v.extend_from_slice(section);
    for &offset in relocs {
        push32(&mut v, offset);
        push32(&mut v, 0); // symbol index
        push16(&mut v, reloc_type);
    }
    // Symbol for the start of the section
    v.extend_from_slice(b".rsrc\0\0\0");
    push32(&mut v, 0); // value
    push16(&mut v, 1); // section number
    push16(&mut v, 0); // type
    v.extend_from_slice(&[3, 0]); // static storage class, no auxiliary records
    push32(&mut v, 4); // empty string table
    v
}
