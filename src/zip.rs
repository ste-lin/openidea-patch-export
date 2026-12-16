//! 最小的 zip 写入器：每个文件用 deflate 压缩（压缩后更大就原样存储），
//! 不写目录项之外的任何扩展信息，所以不会带上 .DS_Store、__MACOSX 之类的东西。

pub struct ZipWriter {
    out: Vec<u8>,
    central: Vec<u8>,
    count: u16,
}

/// 1980-01-01 00:00，zip 的 DOS 时间最小值；补丁包不在乎修改时间
const DOS_TIME: u16 = 0;
const DOS_DATE: u16 = (1 << 5) | 1;

impl ZipWriter {
    pub fn new() -> Self {
        Self { out: Vec::new(), central: Vec::new(), count: 0 }
    }

    pub fn add(&mut self, name: &str, data: &[u8]) {
        let crc = crc32fast::hash(data);
        let deflated = miniz_oxide::deflate::compress_to_vec(data, 6);
        let (method, body): (u16, &[u8]) =
            if deflated.len() < data.len() { (8, &deflated) } else { (0, data) };
        let offset = self.out.len() as u32;
        let name = name.as_bytes();
        // 第 11 位：文件名是 UTF-8（中文文件名在 Windows 资源管理器里也能正常显示）
        let flags: u16 = 1 << 11;

        let w = &mut self.out;
        w.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        w.extend_from_slice(&20u16.to_le_bytes());
        w.extend_from_slice(&flags.to_le_bytes());
        w.extend_from_slice(&method.to_le_bytes());
        w.extend_from_slice(&DOS_TIME.to_le_bytes());
        w.extend_from_slice(&DOS_DATE.to_le_bytes());
        w.extend_from_slice(&crc.to_le_bytes());
        w.extend_from_slice(&(body.len() as u32).to_le_bytes());
        w.extend_from_slice(&(data.len() as u32).to_le_bytes());
        w.extend_from_slice(&(name.len() as u16).to_le_bytes());
        w.extend_from_slice(&0u16.to_le_bytes());
        w.extend_from_slice(name);
        w.extend_from_slice(body);

        let c = &mut self.central;
        c.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        c.extend_from_slice(&20u16.to_le_bytes()); // made by
        c.extend_from_slice(&20u16.to_le_bytes()); // needed
        c.extend_from_slice(&flags.to_le_bytes());
        c.extend_from_slice(&method.to_le_bytes());
        c.extend_from_slice(&DOS_TIME.to_le_bytes());
        c.extend_from_slice(&DOS_DATE.to_le_bytes());
        c.extend_from_slice(&crc.to_le_bytes());
        c.extend_from_slice(&(body.len() as u32).to_le_bytes());
        c.extend_from_slice(&(data.len() as u32).to_le_bytes());
        c.extend_from_slice(&(name.len() as u16).to_le_bytes());
        c.extend_from_slice(&0u16.to_le_bytes()); // extra
        c.extend_from_slice(&0u16.to_le_bytes()); // comment
        c.extend_from_slice(&0u16.to_le_bytes()); // disk
        c.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        c.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        c.extend_from_slice(&offset.to_le_bytes());
        c.extend_from_slice(name);
        self.count += 1;
    }

    pub fn finish(mut self) -> Vec<u8> {
        let cd_offset = self.out.len() as u32;
        let cd_len = self.central.len() as u32;
        self.out.extend_from_slice(&self.central);
        let w = &mut self.out;
        w.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        w.extend_from_slice(&0u16.to_le_bytes());
        w.extend_from_slice(&0u16.to_le_bytes());
        w.extend_from_slice(&self.count.to_le_bytes());
        w.extend_from_slice(&self.count.to_le_bytes());
        w.extend_from_slice(&cd_len.to_le_bytes());
        w.extend_from_slice(&cd_offset.to_le_bytes());
        w.extend_from_slice(&0u16.to_le_bytes());
        self.out
    }
}
