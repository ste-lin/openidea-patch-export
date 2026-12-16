//! 从 .class 文件里读出它的内部类（InnerClasses 属性）。
//! target/ 一般被 git 忽略，插件按文件名搜不到 `Xxx$1.class` 这类文件，
//! 所以从外层类自己记录的内部类列表里找，比按名字猜更准。

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Reader<'a> {
    fn u1(&mut self) -> Option<u8> {
        let v = *self.b.get(self.p)?;
        self.p += 1;
        Some(v)
    }
    fn u2(&mut self) -> Option<u16> {
        let s = self.b.get(self.p..self.p + 2)?;
        self.p += 2;
        Some(u16::from_be_bytes([s[0], s[1]]))
    }
    fn u4(&mut self) -> Option<u32> {
        let s = self.b.get(self.p..self.p + 4)?;
        self.p += 4;
        Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn skip(&mut self, n: usize) -> Option<()> {
        if self.p + n > self.b.len() {
            return None;
        }
        self.p += n;
        Some(())
    }
    fn members(&mut self) -> Option<()> {
        let count = self.u2()?;
        for _ in 0..count {
            self.skip(6)?;
            self.attributes(|_, _| {})?;
        }
        Some(())
    }
    fn attributes(&mut self, mut each: impl FnMut(u16, &'a [u8])) -> Option<()> {
        let count = self.u2()?;
        for _ in 0..count {
            let name = self.u2()?;
            let len = self.u4()? as usize;
            let data = self.b.get(self.p..self.p + len)?;
            self.p += len;
            each(name, data);
        }
        Some(())
    }
}

/// 这个类的内部类的二进制名（`com/acme/User$Inner`），只取以 `<本类>$` 开头的。
/// 解析失败返回空列表。
pub fn inner_classes(bytes: &[u8]) -> Vec<String> {
    parse(bytes).unwrap_or_default()
}

fn parse(bytes: &[u8]) -> Option<Vec<String>> {
    let mut r = Reader { b: bytes, p: 0 };
    if r.u4()? != 0xCAFE_BABE {
        return None;
    }
    r.skip(4)?;
    let cp_count = r.u2()? as usize;
    let mut utf8: Vec<Option<String>> = vec![None; cp_count];
    let mut class_name_index = vec![0u16; cp_count];
    let mut i = 1;
    while i < cp_count {
        let tag = r.u1()?;
        match tag {
            1 => {
                let len = r.u2()? as usize;
                let s = r.b.get(r.p..r.p + len)?;
                r.p += len;
                utf8[i] = Some(String::from_utf8_lossy(s).into_owned());
            }
            7 => class_name_index[i] = r.u2()?,
            8 | 16 | 19 | 20 => r.skip(2)?,
            15 => r.skip(3)?,
            3 | 4 | 9 | 10 | 11 | 12 | 17 | 18 => r.skip(4)?,
            5 | 6 => {
                r.skip(8)?;
                i += 1; // long / double 占两个槽
            }
            _ => return None,
        }
        i += 1;
    }
    let class_name = |idx: u16| -> Option<String> {
        let name_idx = *class_name_index.get(idx as usize)?;
        utf8.get(name_idx as usize)?.clone()
    };
    let utf8_at = |idx: u16| -> Option<String> { utf8.get(idx as usize)?.clone() };

    r.skip(2)?; // access
    let this = class_name(r.u2()?)?;
    r.skip(2)?; // super
    let interfaces = r.u2()? as usize;
    r.skip(interfaces * 2)?;
    r.members()?; // fields
    r.members()?; // methods

    let prefix = format!("{this}$");
    let mut out = Vec::new();
    r.attributes(|name, data| {
        if utf8_at(name).as_deref() != Some("InnerClasses") || data.len() < 2 {
            return;
        }
        let n = u16::from_be_bytes([data[0], data[1]]) as usize;
        for k in 0..n {
            let at = 2 + k * 8;
            let Some(s) = data.get(at..at + 2) else { break };
            let idx = u16::from_be_bytes([s[0], s[1]]);
            if let Some(inner) = class_name(idx) {
                if inner.starts_with(&prefix) && !out.contains(&inner) {
                    out.push(inner);
                }
            }
        }
    })?;
    Some(out)
}
