//! tinyuz stream: decoder is a verbatim logic port of `tuz_decompress_mem`
//! (sisong/tinyuz, MIT, decompress/tuz_dec.c @ 1d74ffa); the encoder is the
//! small greedy encoder that the Luau plugin ports 1:1.

const MIN_MATCH: usize = 2; // tuz_kMinDictMatchLen
const BIG_POS: usize = (1 << 11) + (1 << 9) + (1 << 7) - 1; // tuz_kBigPosForLen
const MIN_LITERAL_LEN: usize = 15; // tuz_kMinLiteralLen
pub const WINDOW: usize = 4096;

// ---------------------------------------------------------------- decoder
struct Mem<'a> {
    code: &'a [u8],
    pos: usize,
    types: u32,
    type_count: u32,
}

impl<'a> Mem<'a> {
    fn byte(&mut self) -> Result<u32, String> {
        let b = *self.code.get(self.pos).ok_or("READ_CODE_ERROR")? as u32;
        self.pos += 1;
        Ok(b)
    }
    fn lowbits(&mut self, bit_count: u32) -> Result<u32, String> {
        let count = self.type_count;
        let result = self.types;
        if count >= bit_count {
            self.type_count = count - bit_count;
            self.types = result >> bit_count;
            Ok(result)
        } else {
            let v = self.byte()?;
            let bc = bit_count - count;
            self.type_count = 8 - bc;
            self.types = v >> bc;
            Ok(result | (v << count))
        }
    }
    fn unpack(&mut self, read_bit: u32) -> Result<usize, String> {
        let mut v: usize = 0;
        loop {
            let lowbit = self.lowbits(read_bit)?;
            v = (v << (read_bit - 1)) + (lowbit & ((1 << (read_bit - 1)) - 1)) as usize;
            if lowbit & (1 << (read_bit - 1)) == 0 {
                return Ok(v);
            }
            v += 1;
        }
    }
}

pub fn decompress(code: &[u8], out_len_hint: usize) -> Result<Vec<u8>, String> {
    let mut s = Mem { code, pos: 4, types: 0, type_count: 0 };
    let mut out: Vec<u8> = Vec::with_capacity(out_len_hint);
    let mut dict_pos_back: usize = 1;
    let mut have_back = false;
    loop {
        if s.lowbits(1)? & 1 == 0 {
            let mut saved_len = s.unpack(2)?;
            let saved_pos;
            if have_back && (s.lowbits(1)? & 1) == 1 {
                saved_pos = dict_pos_back;
            } else {
                let mut r = s.byte()? as usize;
                if r >= 128 {
                    r = ((r & 127) | (s.unpack(3)? << 7)) + 128;
                }
                saved_pos = r;
                saved_len += if saved_pos > BIG_POS { 1 } else { 0 };
            }
            have_back = false;
            if saved_pos != 0 {
                let len = saved_len + MIN_MATCH;
                dict_pos_back = saved_pos;
                if saved_pos > out.len() {
                    return Err("DICT_POS_ERROR".into());
                }
                for _ in 0..len {
                    let b = out[out.len() - saved_pos];
                    out.push(b);
                }
            } else {
                if saved_len == 1 {
                    let n = s.unpack(3)? + MIN_LITERAL_LEN;
                    if s.pos + n > code.len() {
                        return Err("literal overrun".into());
                    }
                    out.extend_from_slice(&code[s.pos..s.pos + n]);
                    s.pos += n;
                    have_back = true;
                    continue;
                }
                dict_pos_back = 1;
                s.type_count = 0;
                if saved_len == 2 {
                } else if saved_len == 3 {
                    return Ok(out);
                } else {
                    return Err("CTRLTYPE_UNKNOW_ERROR".into());
                }
            }
        } else {
            let b = s.byte()? as u8;
            out.push(b);
            have_back = true;
        }
    }
}

pub fn dict_size_of(code: &[u8]) -> u32 {
    u32::from_le_bytes([code[0], code[1], code[2], code[3]])
}

// ---------------------------------------------------------------- encoder
struct Bits {
    out: Vec<u8>,
    flag_idx: usize,
    used: u32,
    have_flag: bool,
}

impl Bits {
    fn bit(&mut self, b: u32) {
        if !self.have_flag || self.used == 8 {
            self.out.push(0);
            self.flag_idx = self.out.len() - 1;
            self.used = 0;
            self.have_flag = true;
        }
        self.out[self.flag_idx] |= ((b & 1) as u8) << self.used;
        self.used += 1;
    }
    fn len_code(&mut self, mut v: usize, read_bit: u32) {
        // groups of (read_bit-1) data bits (LSB first) + continuation bit, emitted outermost first.
        let dbits = read_bit - 1;
        let mask = (1usize << dbits) - 1;
        let mut groups: Vec<(usize, u32)> = vec![(v & mask, 0)];
        v >>= dbits;
        while v > 0 {
            v -= 1;
            groups.push((v & mask, 1));
            v >>= dbits;
        }
        for (d, cont) in groups.into_iter().rev() {
            for k in 0..dbits {
                self.bit(((d >> k) & 1) as u32);
            }
            self.bit(cont);
        }
    }
}

fn key(inp: &[u8], i: usize) -> u32 {
    inp[i] as u32 | (inp[i + 1] as u32) << 8 | (inp[i + 2] as u32) << 16
}

pub fn compress(inp: &[u8]) -> Vec<u8> {
    let n = inp.len();
    let mut bits = Bits { out: Vec::new(), flag_idx: 0, used: 0, have_flag: false };
    let mut table: std::collections::HashMap<u32, usize> = Default::default();
    let mut back_dist: usize = 1;
    let mut have_back = false;
    let mut max_dist: usize = 1;
    let mut i = 0usize;
    let match_len = |p: usize, i: usize| -> usize {
        let mut l = 0;
        while i + l < n && inp[p + l] == inp[i + l] {
            l += 1;
        }
        l
    };
    while i < n {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;
        let mut cands: Vec<usize> = Vec::new();
        if have_back && back_dist <= i {
            cands.push(i - back_dist);
        }
        if i + 3 <= n {
            if let Some(&p) = table.get(&key(inp, i)) {
                if i - p <= WINDOW && !cands.contains(&p) {
                    cands.push(p);
                }
            }
        }
        for p in cands {
            let l = match_len(p, i);
            if l > best_len {
                best_len = l;
                best_dist = i - p;
            }
        }
        let min_len = if best_dist >= 128 { 4 } else { 3 };
        let take = best_len >= min_len;
        let adv;
        if take {
            let l = best_len;
            let d = best_dist;
            bits.bit(0);
            if have_back && d == back_dist {
                bits.len_code(l - MIN_MATCH, 2);
                bits.bit(1);
            } else {
                bits.len_code(l - MIN_MATCH - if d > BIG_POS { 1 } else { 0 }, 2);
                if have_back {
                    bits.bit(0);
                }
                if d < 128 {
                    bits.out.push(d as u8);
                } else {
                    let v = d - 128;
                    bits.out.push(0x80 | (v & 0x7f) as u8);
                    bits.len_code(v >> 7, 3);
                }
            }
            back_dist = d;
            have_back = false;
            max_dist = max_dist.max(d);
            adv = l;
        } else {
            bits.bit(1);
            bits.out.push(inp[i]);
            have_back = true;
            adv = 1;
        }
        for k in i..i + adv {
            if k + 3 <= n {
                table.insert(key(inp, k), k);
            }
        }
        i += adv;
    }
    // stream end control
    bits.bit(0);
    bits.len_code(3, 2);
    if have_back {
        bits.bit(0);
    }
    bits.out.push(0);
    let mut out = Vec::with_capacity(bits.out.len() + 4);
    out.extend_from_slice(&(max_dist as u32).to_le_bytes());
    out.extend_from_slice(&bits.out);
    out
}
