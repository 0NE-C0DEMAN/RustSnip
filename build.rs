// Pure-Rust Windows PE/COFF `.rsrc` resource compiler for `x86_64-pc-windows-gnu`.
// Embeds multi-resolution `assets/rustsnip.ico` (`RT_ICON` + `RT_GROUP_ICON`) and
// `VS_VERSIONINFO` (`RT_VERSION`) directly into RustSnip.exe with zero external tools.

use std::env;
use std::fs;
use std::path::PathBuf;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
const LANG_EN_US: u16 = 0x0409;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const IMAGE_REL_AMD64_ADDR32NB: u16 = 3;

struct IcoEntry {
    width: u8,
    height: u8,
    color_count: u8,
    reserved: u8,
    planes: u16,
    bit_count: u16,
    data: Vec<u8>,
}

fn parse_ico(bytes: &[u8]) -> Vec<IcoEntry> {
    assert!(bytes.len() >= 6, "ico too short");
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let off = 6 + i * 16;
        assert!(off + 16 <= bytes.len(), "ico dir truncated");
        let data_size = u32::from_le_bytes([
            bytes[off + 8],
            bytes[off + 9],
            bytes[off + 10],
            bytes[off + 11],
        ]) as usize;
        let data_off = u32::from_le_bytes([
            bytes[off + 12],
            bytes[off + 13],
            bytes[off + 14],
            bytes[off + 15],
        ]) as usize;
        assert!(data_off + data_size <= bytes.len(), "ico payload truncated");
        entries.push(IcoEntry {
            width: bytes[off],
            height: bytes[off + 1],
            color_count: bytes[off + 2],
            reserved: bytes[off + 3],
            planes: u16::from_le_bytes([bytes[off + 4], bytes[off + 5]]),
            bit_count: u16::from_le_bytes([bytes[off + 6], bytes[off + 7]]),
            data: bytes[data_off..data_off + data_size].to_vec(),
        });
    }
    entries
}

fn build_group_icon_dir(entries: &[IcoEntry]) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + entries.len() * 14);
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = ICO
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for (idx, e) in entries.iter().enumerate() {
        out.push(e.width);
        out.push(e.height);
        out.push(e.color_count);
        out.push(e.reserved);
        let planes = e.planes.max(1);
        let bit_count = if e.bit_count == 0 { 32 } else { e.bit_count };
        out.extend_from_slice(&planes.to_le_bytes());
        out.extend_from_slice(&bit_count.to_le_bytes());
        out.extend_from_slice(&(e.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&((idx + 1) as u16).to_le_bytes()); // nId matching RT_ICON
    }
    out
}

fn pad4(buf: &mut Vec<u8>) {
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

fn write_utf16_z(buf: &mut Vec<u8>, s: &str) {
    for u in s.encode_utf16() {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
}

fn build_version_string(key: &str, value: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let val_utf16_len = (value.encode_utf16().count() + 1) as u16;
    out.extend_from_slice(&0u16.to_le_bytes()); // wLength placeholder
    out.extend_from_slice(&val_utf16_len.to_le_bytes()); // wValueLength (in WORDs)
    out.extend_from_slice(&1u16.to_le_bytes()); // wType = text
    write_utf16_z(&mut out, key);
    pad4(&mut out);
    write_utf16_z(&mut out, value);
    let len = out.len() as u16;
    out[0..2].copy_from_slice(&len.to_le_bytes());
    out
}

fn parse_pkg_version() -> (u16, u16, u16, u16, String) {
    let raw = env!("CARGO_PKG_VERSION");
    let mut parts = raw.split('.').map(|p| p.parse::<u16>().unwrap_or(0));
    let major = parts.next().unwrap_or(1);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    let build = parts.next().unwrap_or(0);
    (
        major,
        minor,
        patch,
        build,
        format!("{major}.{minor}.{patch}.{build}"),
    )
}

fn build_version_info() -> Vec<u8> {
    let (major, minor, patch, build, ver_str) = parse_pkg_version();
    let strings = [
        ("CompanyName", "RustSnip"),
        ("FileDescription", "RustSnip Screenshot & Screen Recorder"),
        ("FileVersion", ver_str.as_str()),
        ("InternalName", "RustSnip"),
        ("OriginalFilename", "RustSnip.exe"),
        ("ProductName", "RustSnip"),
        ("ProductVersion", ver_str.as_str()),
    ];

    // StringTable "040904B0"
    let mut str_table = Vec::new();
    str_table.extend_from_slice(&0u16.to_le_bytes());
    str_table.extend_from_slice(&0u16.to_le_bytes());
    str_table.extend_from_slice(&1u16.to_le_bytes());
    write_utf16_z(&mut str_table, "040904B0");
    for (k, v) in strings {
        pad4(&mut str_table);
        str_table.extend_from_slice(&build_version_string(k, v));
    }
    let st_len = str_table.len() as u16;
    str_table[0..2].copy_from_slice(&st_len.to_le_bytes());

    // StringFileInfo
    let mut sfi = Vec::new();
    sfi.extend_from_slice(&0u16.to_le_bytes());
    sfi.extend_from_slice(&0u16.to_le_bytes());
    sfi.extend_from_slice(&1u16.to_le_bytes());
    write_utf16_z(&mut sfi, "StringFileInfo");
    pad4(&mut sfi);
    sfi.extend_from_slice(&str_table);
    let sfi_len = sfi.len() as u16;
    sfi[0..2].copy_from_slice(&sfi_len.to_le_bytes());

    // Var "Translation"
    let mut var = Vec::new();
    var.extend_from_slice(&0u16.to_le_bytes());
    var.extend_from_slice(&4u16.to_le_bytes()); // 4 bytes
    var.extend_from_slice(&0u16.to_le_bytes()); // binary
    write_utf16_z(&mut var, "Translation");
    pad4(&mut var);
    var.extend_from_slice(&0x0409u16.to_le_bytes());
    var.extend_from_slice(&0x04B0u16.to_le_bytes());
    let var_len = var.len() as u16;
    var[0..2].copy_from_slice(&var_len.to_le_bytes());

    // VarFileInfo
    let mut vfi = Vec::new();
    vfi.extend_from_slice(&0u16.to_le_bytes());
    vfi.extend_from_slice(&0u16.to_le_bytes());
    vfi.extend_from_slice(&1u16.to_le_bytes());
    write_utf16_z(&mut vfi, "VarFileInfo");
    pad4(&mut vfi);
    vfi.extend_from_slice(&var);
    let vfi_len = vfi.len() as u16;
    vfi[0..2].copy_from_slice(&vfi_len.to_le_bytes());

    // VS_FIXEDFILEINFO (52 bytes)
    let mut fixed = Vec::with_capacity(52);
    let ms = ((major as u32) << 16) | (minor as u32);
    let ls = ((patch as u32) << 16) | (build as u32);
    fixed.extend_from_slice(&0xFEEF_04BDu32.to_le_bytes()); // dwSignature
    fixed.extend_from_slice(&0x0001_0000u32.to_le_bytes()); // dwStrucVersion
    fixed.extend_from_slice(&ms.to_le_bytes()); // dwFileVersionMS
    fixed.extend_from_slice(&ls.to_le_bytes()); // dwFileVersionLS
    fixed.extend_from_slice(&ms.to_le_bytes()); // dwProductVersionMS
    fixed.extend_from_slice(&ls.to_le_bytes()); // dwProductVersionLS
    fixed.extend_from_slice(&0x3Fu32.to_le_bytes()); // dwFileFlagsMask
    fixed.extend_from_slice(&0u32.to_le_bytes()); // dwFileFlags
    fixed.extend_from_slice(&0x0004_0004u32.to_le_bytes()); // VOS_NT_WINDOWS32
    fixed.extend_from_slice(&0x0000_0001u32.to_le_bytes()); // VFT_APP
    fixed.extend_from_slice(&0u32.to_le_bytes()); // VFT2_UNKNOWN
    fixed.extend_from_slice(&0u32.to_le_bytes());
    fixed.extend_from_slice(&0u32.to_le_bytes());

    // Root VS_VERSIONINFO
    let mut root = Vec::new();
    root.extend_from_slice(&0u16.to_le_bytes());
    root.extend_from_slice(&(fixed.len() as u16).to_le_bytes());
    root.extend_from_slice(&0u16.to_le_bytes()); // binary fixed info
    write_utf16_z(&mut root, "VS_VERSION_INFO");
    pad4(&mut root);
    root.extend_from_slice(&fixed);
    pad4(&mut root);
    root.extend_from_slice(&sfi);
    pad4(&mut root);
    root.extend_from_slice(&vfi);
    let root_len = root.len() as u16;
    root[0..2].copy_from_slice(&root_len.to_le_bytes());
    root
}

fn push_dir_header(buf: &mut Vec<u8>, id_entries: u16) {
    buf.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    buf.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
    buf.extend_from_slice(&0u16.to_le_bytes()); // MajorVersion
    buf.extend_from_slice(&0u16.to_le_bytes()); // MinorVersion
    buf.extend_from_slice(&0u16.to_le_bytes()); // NumberOfNamedEntries
    buf.extend_from_slice(&id_entries.to_le_bytes()); // NumberOfIdEntries
}

fn build_rsrc_coff(resources: Vec<(u16, Vec<(u16, Vec<u8>)>)>) -> Vec<u8> {
    // Sort types and IDs strictly ascending as required by PE resource directory search.
    let mut types = resources;
    types.sort_by_key(|(t, _)| *t);
    for (_, ids) in &mut types {
        ids.sort_by_key(|(id, _)| *id);
    }

    let mut rsrc = Vec::new();
    let mut relocs: Vec<u32> = Vec::new();

    // Level 1: Root directory (types)
    let root_count = types.len() as u16;
    push_dir_header(&mut rsrc, root_count);
    let root_entries_off = rsrc.len();
    rsrc.resize(root_entries_off + types.len() * 8, 0);

    // Level 2: Type subdirectories (IDs)
    let mut type_dir_offs = Vec::with_capacity(types.len());
    let mut id_entry_offs: Vec<Vec<usize>> = Vec::with_capacity(types.len());
    for (_, ids) in &types {
        let dir_off = rsrc.len();
        type_dir_offs.push(dir_off);
        push_dir_header(&mut rsrc, ids.len() as u16);
        let mut offs = Vec::with_capacity(ids.len());
        for _ in ids {
            offs.push(rsrc.len());
            rsrc.extend_from_slice(&[0u8; 8]);
        }
        id_entry_offs.push(offs);
    }

    // Level 3: ID subdirectories (single en-US language leaf)
    let mut leaf_entry_offs: Vec<Vec<usize>> = Vec::with_capacity(types.len());
    for (ti, (res_type, ids)) in types.iter().enumerate() {
        let re = root_entries_off + ti * 8;
        rsrc[re..re + 4].copy_from_slice(&(*res_type as u32).to_le_bytes());
        rsrc[re + 4..re + 8].copy_from_slice(&((type_dir_offs[ti] as u32) | 0x8000_0000).to_le_bytes());

        let mut l_offs = Vec::with_capacity(ids.len());
        for (ii, (res_id, _)) in ids.iter().enumerate() {
            let lang_dir_off = rsrc.len();
            let ie = id_entry_offs[ti][ii];
            rsrc[ie..ie + 4].copy_from_slice(&(*res_id as u32).to_le_bytes());
            rsrc[ie + 4..ie + 8].copy_from_slice(&((lang_dir_off as u32) | 0x8000_0000).to_le_bytes());

            push_dir_header(&mut rsrc, 1);
            l_offs.push(rsrc.len());
            rsrc.extend_from_slice(&[0u8; 8]);
        }
        leaf_entry_offs.push(l_offs);
    }

    // Data entries (16 bytes each)
    let mut data_entry_offs: Vec<Vec<usize>> = Vec::with_capacity(types.len());
    for (ti, (_, ids)) in types.iter().enumerate() {
        let mut de_offs = Vec::with_capacity(ids.len());
        for (ii, (_, payload)) in ids.iter().enumerate() {
            let de_off = rsrc.len();
            let le = leaf_entry_offs[ti][ii];
            rsrc[le..le + 4].copy_from_slice(&(LANG_EN_US as u32).to_le_bytes());
            rsrc[le + 4..le + 8].copy_from_slice(&(de_off as u32).to_le_bytes());

            relocs.push(de_off as u32); // Relocation for OffsetToData field
            rsrc.extend_from_slice(&0u32.to_le_bytes()); // OffsetToData placeholder
            rsrc.extend_from_slice(&(payload.len() as u32).to_le_bytes()); // Size
            rsrc.extend_from_slice(&0u32.to_le_bytes()); // CodePage
            rsrc.extend_from_slice(&0u32.to_le_bytes()); // Reserved
            de_offs.push(de_off);
        }
        data_entry_offs.push(de_offs);
    }

    // Payloads (4-byte aligned inside .rsrc)
    for (ti, (_, ids)) in types.iter().enumerate() {
        for (ii, (_, payload)) in ids.iter().enumerate() {
            pad4(&mut rsrc);
            let p_off = rsrc.len() as u32;
            let de_off = data_entry_offs[ti][ii];
            rsrc[de_off..de_off + 4].copy_from_slice(&p_off.to_le_bytes());
            rsrc.extend_from_slice(payload);
        }
    }
    pad4(&mut rsrc);

    // Emit AMD64 COFF object file with 1 section (`.rsrc`), relocations, and 1 static symbol.
    let ptr_raw = 20u32 + 40u32;
    let ptr_relocs = ptr_raw + rsrc.len() as u32;
    let ptr_symtab = ptr_relocs + (relocs.len() as u32 * 10);

    let mut obj = Vec::with_capacity(ptr_symtab as usize + 18 + 4);
    // IMAGE_FILE_HEADER (20 bytes)
    obj.extend_from_slice(&IMAGE_FILE_MACHINE_AMD64.to_le_bytes());
    obj.extend_from_slice(&1u16.to_le_bytes()); // NumberOfSections
    obj.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
    obj.extend_from_slice(&ptr_symtab.to_le_bytes());
    obj.extend_from_slice(&1u32.to_le_bytes()); // NumberOfSymbols
    obj.extend_from_slice(&0u16.to_le_bytes()); // SizeOfOptionalHeader
    obj.extend_from_slice(&0u16.to_le_bytes()); // Characteristics

    // IMAGE_SECTION_HEADER (40 bytes)
    obj.extend_from_slice(b".rsrc\0\0\0");
    obj.extend_from_slice(&0u32.to_le_bytes()); // VirtualSize
    obj.extend_from_slice(&0u32.to_le_bytes()); // VirtualAddress
    obj.extend_from_slice(&(rsrc.len() as u32).to_le_bytes());
    obj.extend_from_slice(&ptr_raw.to_le_bytes());
    obj.extend_from_slice(&ptr_relocs.to_le_bytes());
    obj.extend_from_slice(&0u32.to_le_bytes()); // PointerToLinenumbers
    obj.extend_from_slice(&(relocs.len() as u16).to_le_bytes());
    obj.extend_from_slice(&0u16.to_le_bytes()); // NumberOfLinenumbers
    obj.extend_from_slice(&0x4030_0040u32.to_le_bytes()); // INITIALIZED_DATA | ALIGN_4BYTES | MEM_READ

    obj.extend_from_slice(&rsrc);

    // IMAGE_RELOCATION entries (10 bytes each)
    for va in relocs {
        obj.extend_from_slice(&va.to_le_bytes());
        obj.extend_from_slice(&0u32.to_le_bytes()); // SymbolTableIndex = 0 (.rsrc)
        obj.extend_from_slice(&IMAGE_REL_AMD64_ADDR32NB.to_le_bytes());
    }

    // IMAGE_SYMBOL (18 bytes) for `.rsrc`
    obj.extend_from_slice(b".rsrc\0\0\0");
    obj.extend_from_slice(&0u32.to_le_bytes()); // Value
    obj.extend_from_slice(&1i16.to_le_bytes()); // SectionNumber (1-based)
    obj.extend_from_slice(&0u16.to_le_bytes()); // Type
    obj.push(3u8); // IMAGE_SYM_CLASS_STATIC
    obj.push(0u8); // NumberOfAuxSymbols

    // Empty COFF string table (4 bytes)
    obj.extend_from_slice(&4u32.to_le_bytes());
    obj
}

fn main() {
    println!("cargo:rerun-if-changed=assets/rustsnip.ico");
    println!("cargo:rerun-if-changed=build.rs");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let ico_path = PathBuf::from("assets/rustsnip.ico");
    if !ico_path.exists() {
        if env::var("RUSTSNIP_BOOTSTRAP_ICON").ok().as_deref() == Some("1") {
            return;
        }
        panic!("Missing assets/rustsnip.ico — generate it first before building.");
    }
    let ico_bytes = fs::read(&ico_path).expect("read assets/rustsnip.ico");
    let entries = parse_ico(&ico_bytes);
    let icon_resources: Vec<(u16, Vec<u8>)> = entries
        .iter()
        .enumerate()
        .map(|(idx, e)| ((idx + 1) as u16, e.data.clone()))
        .collect();
    let group_dir = build_group_icon_dir(&entries);
    let version_info = build_version_info();

    let obj_bytes = build_rsrc_coff(vec![
        (RT_ICON, icon_resources),
        (RT_GROUP_ICON, vec![(1, group_dir)]),
        (RT_VERSION, vec![(1, version_info)]),
    ]);

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let obj_path = out_dir.join("rustsnip_res.o");
    fs::write(&obj_path, &obj_bytes).expect("write rustsnip_res.o");
    println!("cargo:rustc-link-arg-bin=RustSnip={}", obj_path.display());
}
