// Puts the icon (assets/icon.ico) and the name and version Windows shows for the exe
// into it. Normally a resource compiler does that; writing the object file here means
// Rust alone is enough to build the app.

use std::env;

const NAME: &str = "Ping Island";
const LANG: u32 = 0x409; // English (US)

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let ico = std::fs::read("assets/icon.ico").expect("assets/icon.ico");
    let (images, group) = split_icon(&ico);
    let icons = images.into_iter().enumerate().map(|(i, data)| (i as u32 + 1, data)).collect();
    // Resource types: 3 = icon image, 14 = icon, 16 = version. In rising order, as Windows wants.
    let object = object(&[(3, icons), (14, vec![(1, group)]), (16, vec![(1, version())])]);
    let out = format!("{}/resources.o", env::var("OUT_DIR").unwrap());
    std::fs::write(&out, object).unwrap();
    println!("cargo:rustc-link-arg-bins={out}");
}

/// An .ico file as the images on their own, and the list that ties them together.
fn split_icon(ico: &[u8]) -> (Vec<Vec<u8>>, Vec<u8>) {
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let mut group = ico[..6].to_vec();
    let mut images = Vec::new();
    for i in 0..count {
        let e = &ico[6 + i * 16..][..16];
        let n = |at: usize| u32::from_le_bytes(e[at..at + 4].try_into().unwrap()) as usize;
        images.push(ico[n(12)..n(12) + n(8)].to_vec());
        group.extend(&e[..12]);
        group.extend((i as u16 + 1).to_le_bytes()); // the image's number instead of its place in the file
    }
    (images, group)
}

// ---- Version information ----
fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}
fn pad(v: &mut Vec<u8>) {
    v.resize(v.len().next_multiple_of(4), 0);
}
/// One block: its key, its value (`len` in the unit its type uses) and the blocks inside it.
fn block(key: &str, text: bool, len: usize, value: &[u8], inside: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0u8; 6];
    b.extend(utf16(key));
    pad(&mut b);
    b.extend(value);
    for i in inside {
        pad(&mut b);
        b.extend(i);
    }
    let size = b.len() as u16;
    b[0..2].copy_from_slice(&size.to_le_bytes());
    b[2..4].copy_from_slice(&(len as u16).to_le_bytes());
    b[4..6].copy_from_slice(&(text as u16).to_le_bytes());
    b
}
fn version() -> Vec<u8> {
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let part = |n: &str| env::var(format!("CARGO_PKG_VERSION_{n}")).unwrap().parse::<u32>().unwrap();
    let (high, low) = (part("MAJOR") << 16 | part("MINOR"), part("PATCH") << 16);
    // Signature, layout version, file version, product version, flags, Windows, program.
    let fixed: Vec<u8> =
        [0xFEEF04BD, 0x10000, high, low, high, low, 0x3F, 0, 0x40004, 1, 0, 0, 0].into_iter().flat_map(u32::to_le_bytes).collect();
    let line = |key: &str, v: &str| block(key, true, v.encode_utf16().count() + 1, &utf16(v), &[]);
    let lines = [
        line("FileDescription", NAME),
        line("FileVersion", &version),
        line("InternalName", "pingisland"),
        line("OriginalFilename", "pingisland.exe"),
        line("ProductName", NAME),
        line("ProductVersion", &version),
    ];
    let table = block("040904B0", true, 0, &[], &lines);
    let strings = block("StringFileInfo", true, 0, &[], &[table]);
    let translation = block("Translation", false, 4, &[0x09, 0x04, 0xB0, 0x04], &[]);
    let vars = block("VarFileInfo", true, 0, &[], &[translation]);
    block("VS_VERSION_INFO", false, fixed.len(), &fixed, &[strings, vars])
}

// ---- Object file ----
/// A COFF object with one .rsrc section: folders by type, then number, then language.
fn object(types: &[(u32, Vec<(u32, Vec<u8>)>)]) -> Vec<u8> {
    const FOLDER: u32 = 0x8000_0000;
    let items: usize = types.iter().map(|t| t.1.len()).sum();
    let numbers_at = 16 + 8 * types.len();
    let languages_at = numbers_at + 16 * types.len() + 8 * items;
    let entries_at = languages_at + 24 * items;
    let data_at = entries_at + 16 * items;

    let folder = |n: usize| {
        let mut f = vec![0u8; 14];
        f.extend((n as u16).to_le_bytes());
        f
    };
    let link = |id: u32, to: u32| [id.to_le_bytes(), to.to_le_bytes()].concat();
    let (mut top, mut numbers, mut languages, mut entries, mut data) = (folder(types.len()), vec![], vec![], vec![], vec![]);
    let mut fixes = Vec::new(); // places holding an address the linker must fill in
    let mut item = 0;
    for (kind, list) in types {
        top.extend(link(*kind, FOLDER | (numbers_at + numbers.len()) as u32));
        numbers.extend(folder(list.len()));
        for (id, bytes) in list {
            numbers.extend(link(*id, FOLDER | (languages_at + 24 * item) as u32));
            languages.extend(folder(1));
            languages.extend(link(LANG, (entries_at + 16 * item) as u32));
            fixes.push((entries_at + 16 * item) as u32);
            for v in [(data_at + data.len()) as u32, bytes.len() as u32, 0, 0] {
                entries.extend(v.to_le_bytes());
            }
            data.extend(bytes);
            data.resize(data.len().next_multiple_of(8), 0);
            item += 1;
        }
    }
    let section = [top, numbers, languages, entries, data].concat();

    let section_at = 20 + 40;
    let fixes_at = section_at + section.len();
    let symbols_at = fixes_at + 10 * fixes.len();
    let mut o = Vec::new();
    let (w, d) = (|v: u32| (v as u16).to_le_bytes(), |v: usize| (v as u32).to_le_bytes());
    o.extend(w(0x8664)); // x64
    o.extend(w(1)); // sections
    o.extend(d(0));
    o.extend(d(symbols_at));
    o.extend(d(1)); // symbols
    o.extend(d(0));
    o.extend(b".rsrc\0\0\0");
    o.extend(d(0));
    o.extend(d(0));
    o.extend(d(section.len()));
    o.extend(d(section_at));
    o.extend(d(fixes_at));
    o.extend(d(0));
    o.extend(w(fixes.len() as u32));
    o.extend(w(0));
    o.extend(d(0x4030_0040)); // data, read-only, on 4 bytes
    o.extend(section);
    for f in fixes {
        o.extend(f.to_le_bytes());
        o.extend(d(0)); // relative to symbol 0
        o.extend(w(3)); // an address relative to the start of the exe
    }
    o.extend(b".rsrc\0\0\0");
    o.extend(d(0));
    o.extend(w(1)); // in section 1
    o.extend(w(0));
    o.extend([3, 0]); // static
    o.extend(d(4)); // no long names
    o
}
