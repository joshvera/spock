//! How fast the seen set takes states, the ceiling on any engine's states per second.
//!
//! The workload is a BFS's: `distinct` states, each inserted about `dup` times in a random
//! order, split across `threads` workers. Prints one JSON object per run.
//!
//! usage: ceilings [WIDTH_WORDS] [DISTINCT] [DUP] [THREADS...]

use std::time::Instant;

use spock_engine::seen::{EntryHash, Inserted, PlainSeen, Seen};

/// A bijection on u64, so state `k`'s words look random.
fn mix(mut x: u64) -> u64 {
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^ (x >> 33)
}

fn state(k: u64, width: usize, out: &mut [u32]) {
    for (i, w) in out.iter_mut().enumerate().take(width) {
        *w = mix(k.wrapping_add(i as u64 * 0x9e37_79b9)) as u32;
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let width: usize = args.first().map_or(4, |a| a.parse().unwrap());
    let distinct: u64 = args.get(1).map_or(20_000_000, |a| a.parse().unwrap());
    let dup: u64 = args.get(2).map_or(5, |a| a.parse().unwrap());
    let ahead: usize = std::env::var("AHEAD").map_or(0, |a| a.parse().unwrap());
    let threads: Vec<usize> = if args.len() > 3 {
        args[3..].iter().map(|a| a.parse().unwrap()).collect()
    } else {
        vec![1, 4, 8, 12]
    };
    let inserts = distinct * dup;
    // At most half full.
    let capacity_log2 = (distinct * 2).next_power_of_two().trailing_zeros();
    for &t in &threads {
        let set = PlainSeen::new(width, capacity_log2, t);
        let started = Instant::now();
        let news: u64 = std::thread::scope(|s| {
            let set = &set;
            let handles: Vec<_> = (0..t)
                .map(|worker| {
                    s.spawn(move || {
                        let mut w = set.writer(worker);
                        let mut buf = vec![0u32; width];
                        let mut news = 0u64;
                        let per = inserts / t as u64;
                        let from = per * worker as u64;
                        if ahead == 0 {
                            for i in from..from + per {
                                let k = mix(i ^ 0x5bd1_e995) % distinct;
                                state(k, width, &mut buf);
                                if let Inserted::New(_) = w.put(&buf, 0) {
                                    news += 1;
                                }
                            }
                            return news;
                        }
                        // A ring of the next `ahead` states, hashed and prefetched.
                        let mut ring = vec![0u32; width * ahead];
                        let mut hashes = vec![None::<EntryHash>; ahead];
                        let fill = |i: u64, ring: &mut [u32], hashes: &mut [Option<EntryHash>]| {
                            let r = (i % ahead as u64) as usize;
                            let k = mix(i ^ 0x5bd1_e995) % distinct;
                            state(k, width, &mut ring[r * width..(r + 1) * width]);
                            let entry = &ring[r * width..(r + 1) * width];
                            let h = set.hash(entry, entry);
                            hashes[r] = Some(h);
                            set.prefetch(h);
                        };
                        let end = from + per;
                        for i in from..(from + ahead as u64).min(end) {
                            fill(i, &mut ring, &mut hashes);
                        }
                        for i in from..end {
                            let r = (i % ahead as u64) as usize;
                            buf.copy_from_slice(&ring[r * width..(r + 1) * width]);
                            let h = hashes[r].expect("filled ahead");
                            if i + (ahead as u64) < end {
                                fill(i + ahead as u64, &mut ring, &mut hashes);
                            }
                            if let Inserted::New(_) = w.insert_key(&buf, &buf, h, 0) {
                                news += 1;
                            }
                        }
                        news
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).sum()
        });
        let secs = started.elapsed().as_secs_f64();
        println!(
            "{{\"width_words\": {width}, \"distinct\": {distinct}, \"inserts\": {}, \"new\": {news}, \"threads\": {t}, \"prefetch_ahead\": {ahead}, \"seconds\": {secs:.3}, \"inserts_per_s\": {:.0}}}",
            inserts / t as u64 * t as u64,
            (inserts / t as u64 * t as u64) as f64 / secs
        );
    }
}
