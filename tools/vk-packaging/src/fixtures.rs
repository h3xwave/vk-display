//! Minimal, non-executable PE headers for offline artifact checks.
pub const VERSION: &str = "0.1.1";
pub const REVISION: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
pub const ZIP: &str = "vk-display-v0.1.1-windows-x64-portable.zip";
pub const SETUP: &str = "vk-display-v0.1.1-windows-x64-setup.exe";
pub const IDENTITY: &str =
    r#"<assemblyIdentity type="win32" name="VKDisplay.Smoke.Fixture" version="1.0.0.0"/>"#;
pub fn xml() -> String {
    format!(
        r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
{IDENTITY}
<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
<requestedExecutionLevel level="asInvoker" uiAccess="false"/>
</requestedPrivileges></security></trustInfo></assembly>"#
    )
}

pub fn put16(data: &mut [u8], at: usize, value: u16) {
    data[at..at + 2].copy_from_slice(&value.to_le_bytes())
}
pub fn put32(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes())
}

fn header(gui: bool, size: usize) -> Vec<u8> {
    let mut data = vec![0; 512 + size];
    data[0..2].copy_from_slice(b"MZ");
    put32(&mut data, 60, 64);
    data[64..68].copy_from_slice(b"PE\0\0");
    put16(&mut data, 68, if gui { 0x8664 } else { 0x14c });
    put16(&mut data, 70, 1);
    let opt = if gui { 240 } else { 224 };
    put16(&mut data, 84, opt);
    put16(&mut data, 88, if gui { 0x20b } else { 0x10b });
    let row = 88 + opt as usize;
    put32(&mut data, row + 8, size as u32);
    put32(&mut data, row + 12, 0x1000);
    put32(&mut data, row + 16, size as u32);
    put32(&mut data, row + 20, 512);
    data
}

pub fn app(name: &str) -> Vec<u8> {
    let mut data = header(true, 256);
    put16(&mut data, 88 + 68, 2);
    put32(&mut data, 88 + 108, 2);
    put32(&mut data, 88 + 120, 0x1000);
    put32(&mut data, 88 + 124, 40);
    put32(&mut data, 512 + 12, 0x1040);
    data[576..576 + name.len()].copy_from_slice(name.as_bytes());
    data
}

pub fn setup(manifests: &[&[u8]], named: bool) -> Vec<u8> {
    const DIR: u32 = 1 << 31;
    let branch = if named { 32 } else { 24 };
    let langs = branch + 24;
    let string_at = langs + 16 + 8 * manifests.len();
    let rows = string_at + if named { 4 } else { 0 };
    let mut at = rows + 16 * manifests.len();
    let size = at + manifests.iter().map(|x| x.len()).sum::<usize>();
    let mut data = header(false, size);
    put32(&mut data, 88 + 92, 16);
    put32(&mut data, 88 + 112, 0x1000);
    put32(&mut data, 88 + 116, size as u32);
    let bytes = &mut data[512..];
    if named {
        put16(bytes, 12, 1);
        put32(bytes, 16, DIR | string_at as u32);
        put32(bytes, 20, DIR | branch as u32);
        put16(bytes, string_at, 1);
        put16(bytes, string_at + 2, 65);
    }
    put16(bytes, 14, 1);
    put32(bytes, branch - 8, 24);
    put32(bytes, branch - 4, DIR | branch as u32);
    put16(bytes, branch + 14, 1);
    put32(bytes, branch + 16, 1);
    put32(bytes, branch + 20, DIR | langs as u32);
    put16(bytes, langs + 14, manifests.len() as u16);
    for (i, xml) in manifests.iter().enumerate() {
        let row = rows + 16 * i;
        put32(bytes, langs + 16 + 8 * i, 0x409 + i as u32);
        put32(bytes, langs + 20 + 8 * i, row as u32);
        put32(bytes, row, 0x1000 + at as u32);
        put32(bytes, row + 4, xml.len() as u32);
        bytes[at..at + xml.len()].copy_from_slice(xml);
        at += xml.len();
    }
    data
}
