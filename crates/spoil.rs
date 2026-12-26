//! Проверка порчей: из правильных данных получаются тысячи испорченных. Разбор чужого не должен ни
//! падать, ни принимать подделку. Случайность одна и та же, поэтому найденное легко повторить.

pub fn spoil(good: &[u8], rounds: usize, mut check: impl FnMut(&[u8])) {
    for end in 0..good.len().min(3000) {
        check(&good[..end]);
    }
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut below = |limit: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % limit.max(1) as u64) as usize
    };
    for _ in 0..rounds {
        let mut bad = good.to_vec();
        for _ in 0..=below(3) {
            let at = below(bad.len());
            match below(6) {
                0 if at < bad.len() => bad[at] ^= 1 << below(8),
                1 if at < bad.len() => bad[at] = [0, 1, 0x7f, 0x80, 0xff][below(5)],
                // Длины и смещения: самое любимое место подделок.
                2 if at + 4 <= bad.len() => {
                    let number = [0, 1, 0x7fff_ffff, 0x8000_0000, u32::MAX, at as u32][below(6)];
                    bad[at..at + 4].copy_from_slice(&number.to_be_bytes());
                }
                3 => bad.truncate(at),
                4 => bad.insert(at, below(256) as u8),
                _ => {
                    let part = bad[at..bad.len().min(at + 1 + below(40))].to_vec();
                    bad.splice(at..at, part);
                }
            }
        }
        if bad != good {
            check(&bad);
        }
    }
}
