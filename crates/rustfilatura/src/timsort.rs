//! Port of CPython 3.12 `list.sort()` (Objects/listobject.c, TimSort with powersort merge
//! policy). Needed where Python sorts with a comparator that is not a strict weak
//! ordering (e.g. charset_normalizer's `CharsetMatch.__lt__`): the resulting order then
//! depends on the exact sequence of comparisons, which this port reproduces.

const MIN_GALLOP: isize = 7;

struct Run {
    base: usize,
    len: usize,
    power: i32,
}

struct MergeState<'a, F: FnMut(usize, usize) -> bool> {
    lt: &'a mut F,
    min_gallop: isize,
    pending: Vec<Run>,
    listlen: usize,
}

/// Sort `v` (indices into the caller's items) like `list.sort()` with `lt(a, b)` = `a < b`.
pub fn list_sort<F: FnMut(usize, usize) -> bool>(v: &mut [usize], mut lt: F) {
    let n = v.len();
    if n < 2 {
        return;
    }
    let mut ms = MergeState { lt: &mut lt, min_gallop: MIN_GALLOP, pending: Vec::new(), listlen: n };
    let mut lo = 0usize;
    let mut nremaining = n;
    let minrun = merge_compute_minrun(nremaining);
    loop {
        let (mut nrun, descending) = count_run(&mut ms, v, lo, lo + nremaining);
        if descending {
            v[lo..lo + nrun].reverse();
        }
        if nrun < minrun {
            let force = if nremaining <= minrun { nremaining } else { minrun };
            binarysort(&mut ms, v, lo, lo + force, lo + nrun);
            nrun = force;
        }
        found_new_run(&mut ms, v, nrun);
        ms.pending.push(Run { base: lo, len: nrun, power: 0 });
        lo += nrun;
        nremaining -= nrun;
        if nremaining == 0 {
            break;
        }
    }
    merge_force_collapse(&mut ms, v);
}

fn merge_compute_minrun(mut n: usize) -> usize {
    let mut r = 0;
    while n >= 64 {
        r |= n & 1;
        n >>= 1;
    }
    n + r
}

fn count_run<F: FnMut(usize, usize) -> bool>(ms: &mut MergeState<F>, v: &[usize], lo: usize, hi: usize) -> (usize, bool) {
    let mut lo = lo + 1;
    if lo == hi {
        return (1, false);
    }
    let mut n = 2;
    if (ms.lt)(v[lo], v[lo - 1]) {
        lo += 1;
        while lo < hi {
            if (ms.lt)(v[lo], v[lo - 1]) {
                lo += 1;
                n += 1;
            } else {
                break;
            }
        }
        (n, true)
    } else {
        lo += 1;
        while lo < hi {
            if (ms.lt)(v[lo], v[lo - 1]) {
                break;
            }
            lo += 1;
            n += 1;
        }
        (n, false)
    }
}

fn binarysort<F: FnMut(usize, usize) -> bool>(ms: &mut MergeState<F>, v: &mut [usize], lo: usize, hi: usize, start: usize) {
    let mut start = start;
    if lo == start {
        start += 1;
    }
    while start < hi {
        let mut l = lo;
        let mut r = start;
        let pivot = v[r];
        loop {
            let p = l + ((r - l) >> 1);
            if (ms.lt)(pivot, v[p]) {
                r = p;
            } else {
                l = p + 1;
            }
            if l >= r {
                break;
            }
        }
        let mut p = start;
        while p > l {
            v[p] = v[p - 1];
            p -= 1;
        }
        v[l] = pivot;
        start += 1;
    }
}

/// gallop_left(key, a[0..n], hint)
fn gallop_left<F: FnMut(usize, usize) -> bool>(ms: &mut MergeState<F>, key: usize, a: &[usize], n: usize, hint: usize) -> usize {
    let mut lastofs: isize = 0;
    let mut ofs: isize = 1;
    let hint_i = hint as isize;
    if (ms.lt)(a[hint], key) {
        let maxofs = n as isize - hint_i;
        while ofs < maxofs {
            if (ms.lt)(a[(hint_i + ofs) as usize], key) {
                lastofs = ofs;
                ofs = (ofs << 1) + 1;
            } else {
                break;
            }
        }
        if ofs > maxofs {
            ofs = maxofs;
        }
        lastofs += hint_i;
        ofs += hint_i;
    } else {
        let maxofs = hint_i + 1;
        while ofs < maxofs {
            if (ms.lt)(a[(hint_i - ofs) as usize], key) {
                break;
            }
            lastofs = ofs;
            ofs = (ofs << 1) + 1;
        }
        if ofs > maxofs {
            ofs = maxofs;
        }
        let k = lastofs;
        lastofs = hint_i - ofs;
        ofs = hint_i - k;
    }
    lastofs += 1;
    while lastofs < ofs {
        let m = lastofs + ((ofs - lastofs) >> 1);
        if (ms.lt)(a[m as usize], key) {
            lastofs = m + 1;
        } else {
            ofs = m;
        }
    }
    ofs as usize
}

/// gallop_right(key, a[0..n], hint)
fn gallop_right<F: FnMut(usize, usize) -> bool>(ms: &mut MergeState<F>, key: usize, a: &[usize], n: usize, hint: usize) -> usize {
    let mut lastofs: isize = 0;
    let mut ofs: isize = 1;
    let hint_i = hint as isize;
    if (ms.lt)(key, a[hint]) {
        let maxofs = hint_i + 1;
        while ofs < maxofs {
            if (ms.lt)(key, a[(hint_i - ofs) as usize]) {
                lastofs = ofs;
                ofs = (ofs << 1) + 1;
            } else {
                break;
            }
        }
        if ofs > maxofs {
            ofs = maxofs;
        }
        let k = lastofs;
        lastofs = hint_i - ofs;
        ofs = hint_i - k;
    } else {
        let maxofs = n as isize - hint_i;
        while ofs < maxofs {
            if (ms.lt)(key, a[(hint_i + ofs) as usize]) {
                break;
            }
            lastofs = ofs;
            ofs = (ofs << 1) + 1;
        }
        if ofs > maxofs {
            ofs = maxofs;
        }
        lastofs += hint_i;
        ofs += hint_i;
    }
    lastofs += 1;
    while lastofs < ofs {
        let m = lastofs + ((ofs - lastofs) >> 1);
        if (ms.lt)(key, a[m as usize]) {
            ofs = m;
        } else {
            lastofs = m + 1;
        }
    }
    ofs as usize
}

fn merge_lo<F: FnMut(usize, usize) -> bool>(ms: &mut MergeState<F>, v: &mut [usize], ssa: usize, na: usize, ssb: usize, nb: usize) {
    let tmp: Vec<usize> = v[ssa..ssa + na].to_vec();
    let (mut na, mut nb) = (na, nb);
    let mut dest = ssa;
    let mut pa = 0usize;
    let mut pb = ssb;
    v[dest] = v[pb];
    dest += 1;
    pb += 1;
    nb -= 1;
    enum End {
        Succeed,
        CopyB,
    }
    let end: End = 'outer: {
        if nb == 0 {
            break 'outer End::Succeed;
        }
        if na == 1 {
            break 'outer End::CopyB;
        }
        let mut min_gallop = ms.min_gallop;
        loop {
            let mut acount: isize = 0;
            let mut bcount: isize = 0;
            loop {
                if (ms.lt)(v[pb], tmp[pa]) {
                    v[dest] = v[pb];
                    dest += 1;
                    pb += 1;
                    bcount += 1;
                    acount = 0;
                    nb -= 1;
                    if nb == 0 {
                        break 'outer End::Succeed;
                    }
                    if bcount >= min_gallop {
                        break;
                    }
                } else {
                    v[dest] = tmp[pa];
                    dest += 1;
                    pa += 1;
                    acount += 1;
                    bcount = 0;
                    na -= 1;
                    if na == 1 {
                        break 'outer End::CopyB;
                    }
                    if acount >= min_gallop {
                        break;
                    }
                }
            }
            min_gallop += 1;
            loop {
                if min_gallop > 1 {
                    min_gallop -= 1;
                }
                ms.min_gallop = min_gallop;
                let k = gallop_right(ms, v[pb], &tmp[pa..pa + na], na, 0);
                acount = k as isize;
                if k > 0 {
                    v[dest..dest + k].copy_from_slice(&tmp[pa..pa + k]);
                    dest += k;
                    pa += k;
                    na -= k;
                    if na == 1 {
                        break 'outer End::CopyB;
                    }
                    if na == 0 {
                        break 'outer End::Succeed;
                    }
                }
                v[dest] = v[pb];
                dest += 1;
                pb += 1;
                nb -= 1;
                if nb == 0 {
                    break 'outer End::Succeed;
                }
                let key = tmp[pa];
                let k = {
                    let slice: Vec<usize> = v[pb..pb + nb].to_vec();
                    gallop_left(ms, key, &slice, nb, 0)
                };
                bcount = k as isize;
                if k > 0 {
                    v.copy_within(pb..pb + k, dest);
                    dest += k;
                    pb += k;
                    nb -= k;
                    if nb == 0 {
                        break 'outer End::Succeed;
                    }
                }
                v[dest] = tmp[pa];
                dest += 1;
                pa += 1;
                na -= 1;
                if na == 1 {
                    break 'outer End::CopyB;
                }
                if !(acount >= MIN_GALLOP || bcount >= MIN_GALLOP) {
                    break;
                }
            }
            min_gallop += 1;
            ms.min_gallop = min_gallop;
        }
    };
    match end {
        End::Succeed => {
            if na > 0 {
                v[dest..dest + na].copy_from_slice(&tmp[pa..pa + na]);
            }
        }
        End::CopyB => {
            v.copy_within(pb..pb + nb, dest);
            v[dest + nb] = tmp[pa];
        }
    }
}

fn merge_hi<F: FnMut(usize, usize) -> bool>(ms: &mut MergeState<F>, v: &mut [usize], ssa: usize, na: usize, ssb: usize, nb: usize) {
    let tmp: Vec<usize> = v[ssb..ssb + nb].to_vec();
    let (mut na, mut nb) = (na, nb);
    let basea = ssa;
    // dest, pa (into v), pb (into tmp) point at the last elements
    let mut dest: isize = (ssb + nb - 1) as isize;
    let mut pb: isize = nb as isize - 1;
    let mut pa: isize = (ssa + na - 1) as isize;
    v[dest as usize] = v[pa as usize];
    dest -= 1;
    pa -= 1;
    na -= 1;
    enum End {
        Succeed,
        CopyA,
    }
    let end: End = 'outer: {
        if na == 0 {
            break 'outer End::Succeed;
        }
        if nb == 1 {
            break 'outer End::CopyA;
        }
        let mut min_gallop = ms.min_gallop;
        loop {
            let mut acount: isize = 0;
            let mut bcount: isize = 0;
            loop {
                if (ms.lt)(tmp[pb as usize], v[pa as usize]) {
                    v[dest as usize] = v[pa as usize];
                    dest -= 1;
                    pa -= 1;
                    acount += 1;
                    bcount = 0;
                    na -= 1;
                    if na == 0 {
                        break 'outer End::Succeed;
                    }
                    if acount >= min_gallop {
                        break;
                    }
                } else {
                    v[dest as usize] = tmp[pb as usize];
                    dest -= 1;
                    pb -= 1;
                    bcount += 1;
                    acount = 0;
                    nb -= 1;
                    if nb == 1 {
                        break 'outer End::CopyA;
                    }
                    if bcount >= min_gallop {
                        break;
                    }
                }
            }
            min_gallop += 1;
            loop {
                if min_gallop > 1 {
                    min_gallop -= 1;
                }
                ms.min_gallop = min_gallop;
                let key = tmp[pb as usize];
                let k = {
                    let slice: Vec<usize> = v[basea..basea + na].to_vec();
                    gallop_right(ms, key, &slice, na, na - 1)
                };
                let k = na - k;
                acount = k as isize;
                if k > 0 {
                    dest -= k as isize;
                    pa -= k as isize;
                    let src = (pa + 1) as usize;
                    v.copy_within(src..src + k, (dest + 1) as usize);
                    na -= k;
                    if na == 0 {
                        break 'outer End::Succeed;
                    }
                }
                v[dest as usize] = tmp[pb as usize];
                dest -= 1;
                pb -= 1;
                nb -= 1;
                if nb == 1 {
                    break 'outer End::CopyA;
                }
                let key = v[pa as usize];
                let k = gallop_left(ms, key, &tmp[0..nb], nb, nb - 1);
                let k = nb - k;
                bcount = k as isize;
                if k > 0 {
                    dest -= k as isize;
                    pb -= k as isize;
                    let src = (pb + 1) as usize;
                    let d = (dest + 1) as usize;
                    v[d..d + k].copy_from_slice(&tmp[src..src + k]);
                    nb -= k;
                    if nb == 1 {
                        break 'outer End::CopyA;
                    }
                    if nb == 0 {
                        break 'outer End::Succeed;
                    }
                }
                v[dest as usize] = v[pa as usize];
                dest -= 1;
                pa -= 1;
                na -= 1;
                if na == 0 {
                    break 'outer End::Succeed;
                }
                if !(acount >= MIN_GALLOP || bcount >= MIN_GALLOP) {
                    break;
                }
            }
            min_gallop += 1;
            ms.min_gallop = min_gallop;
        }
    };
    match end {
        End::Succeed => {
            if nb > 0 {
                // memcpy(dest - (nb-1), baseb, nb)
                let d = (dest - (nb as isize - 1)) as usize;
                v[d..d + nb].copy_from_slice(&tmp[0..nb]);
            }
        }
        End::CopyA => {
            // memmove(dest + 1 - na, ssa + 1 - na, na); dest -= na; ssa -= na; *dest = *ssb
            let d = (dest + 1 - na as isize) as usize;
            let s = (pa + 1 - na as isize) as usize;
            v.copy_within(s..s + na, d);
            dest -= na as isize;
            v[dest as usize] = tmp[pb as usize];
        }
    }
}

fn merge_at<F: FnMut(usize, usize) -> bool>(ms: &mut MergeState<F>, v: &mut [usize], i: usize) {
    let mut ssa = ms.pending[i].base;
    let mut na = ms.pending[i].len;
    let ssb = ms.pending[i + 1].base;
    let mut nb = ms.pending[i + 1].len;
    ms.pending[i].len = na + nb;
    if i + 3 == ms.pending.len() {
        let last = ms.pending.pop().unwrap();
        ms.pending[i + 1] = last;
    } else {
        ms.pending.pop();
    }
    let k = {
        let slice: Vec<usize> = v[ssa..ssa + na].to_vec();
        gallop_right(ms, v[ssb], &slice, na, 0)
    };
    ssa += k;
    na -= k;
    if na == 0 {
        return;
    }
    let key = v[ssa + na - 1];
    nb = {
        let slice: Vec<usize> = v[ssb..ssb + nb].to_vec();
        gallop_left(ms, key, &slice, nb, nb - 1)
    };
    if nb == 0 {
        return;
    }
    if na <= nb {
        merge_lo(ms, v, ssa, na, ssb, nb);
    } else {
        merge_hi(ms, v, ssa, na, ssb, nb);
    }
}

fn powerloop(s1: usize, n1: usize, n2: usize, n: usize) -> i32 {
    let mut result = 0;
    let mut a = 2 * s1 + n1;
    let mut b = a + n1 + n2;
    loop {
        result += 1;
        if a >= n {
            a -= n;
            b -= n;
        } else if b >= n {
            break;
        }
        a <<= 1;
        b <<= 1;
    }
    result
}

fn found_new_run<F: FnMut(usize, usize) -> bool>(ms: &mut MergeState<F>, v: &mut [usize], n2: usize) {
    if !ms.pending.is_empty() {
        let last = ms.pending.len() - 1;
        let s1 = ms.pending[last].base;
        let n1 = ms.pending[last].len;
        let power = powerloop(s1, n1, n2, ms.listlen);
        while ms.pending.len() > 1 && ms.pending[ms.pending.len() - 2].power > power {
            let i = ms.pending.len() - 2;
            merge_at(ms, v, i);
        }
        let last = ms.pending.len() - 1;
        ms.pending[last].power = power;
    }
}

fn merge_force_collapse<F: FnMut(usize, usize) -> bool>(ms: &mut MergeState<F>, v: &mut [usize]) {
    while ms.pending.len() > 1 {
        let mut n = ms.pending.len() - 2;
        if n > 0 && ms.pending[n - 1].len < ms.pending[n + 1].len {
            n -= 1;
        }
        merge_at(ms, v, n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_consistently() {
        let mut rng = 12345u64;
        for n in [0usize, 1, 2, 5, 63, 64, 65, 200, 1000, 5000] {
            let vals: Vec<u32> = (0..n)
                .map(|_| {
                    rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    ((rng >> 33) % 50) as u32
                })
                .collect();
            let mut idx: Vec<usize> = (0..n).collect();
            list_sort(&mut idx, |a, b| vals[a] < vals[b]);
            let mut expected: Vec<usize> = (0..n).collect();
            expected.sort_by_key(|&i| vals[i]);
            assert_eq!(idx, expected, "n={}", n);
        }
    }
}
