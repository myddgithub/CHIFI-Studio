//! Tests for `native/dsd_queue.h`, the queue the ASIO driver callback reads.
//!
//! The callback may not wait, so the queue is lock-free, and that kind of code
//! is easy to get wrong in ways that only show under load. These tests drive
//! the same C++ class through `native/dsd_queue_capi.cpp`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

extern "C" {
    fn hifi_dsd_queue_new(block_pairs: usize, pool_blocks: usize) -> *mut c_void;
    fn hifi_dsd_queue_free(q: *mut c_void);
    fn hifi_dsd_queue_append(q: *mut c_void, interleaved: *const u8, pairs: usize) -> i32;
    fn hifi_dsd_queue_cut(q: *mut c_void, interleaved: *const u8, pairs: usize) -> i32;
    fn hifi_dsd_queue_reclaim(q: *mut c_void);
    fn hifi_dsd_queue_read(
        q: *mut c_void,
        left: *mut u8,
        right: *mut u8,
        n: usize,
        consume: i32,
    ) -> usize;
    fn hifi_dsd_queue_ahead(q: *mut c_void) -> usize;
    fn hifi_dsd_queue_drained(q: *mut c_void) -> i32;
    fn hifi_dsd_queue_gaps(q: *mut c_void) -> u32;
    fn hifi_dsd_queue_live_blocks(q: *mut c_void) -> usize;
}

/// One producer thread and one consumer thread may use the queue together;
/// that is the contract under test.
struct Queue(*mut c_void);
unsafe impl Send for Queue {}
unsafe impl Sync for Queue {}

impl Queue {
    fn new(block_pairs: usize, pool_blocks: usize) -> Self {
        let q = unsafe { hifi_dsd_queue_new(block_pairs, pool_blocks) };
        assert!(!q.is_null());
        Queue(q)
    }
    fn append(&self, interleaved: &[u8]) {
        let rc =
            unsafe { hifi_dsd_queue_append(self.0, interleaved.as_ptr(), interleaved.len() / 2) };
        assert_eq!(rc, 0);
    }
    fn cut(&self, interleaved: &[u8]) {
        let rc = unsafe { hifi_dsd_queue_cut(self.0, interleaved.as_ptr(), interleaved.len() / 2) };
        assert_eq!(rc, 0);
    }
    fn reclaim(&self) {
        unsafe { hifi_dsd_queue_reclaim(self.0) }
    }
    fn read_into(&self, left: &mut [u8], right: &mut [u8], consume: bool) -> usize {
        assert_eq!(left.len(), right.len());
        unsafe {
            hifi_dsd_queue_read(
                self.0,
                left.as_mut_ptr(),
                right.as_mut_ptr(),
                left.len(),
                i32::from(consume),
            )
        }
    }
    /// Read up to `n` pairs; returns the left and right bytes that were there.
    fn read(&self, n: usize) -> (Vec<u8>, Vec<u8>) {
        let mut l = vec![0u8; n];
        let mut r = vec![0u8; n];
        let got = self.read_into(&mut l, &mut r, true);
        l.truncate(got);
        r.truncate(got);
        (l, r)
    }
    fn ahead(&self) -> usize {
        unsafe { hifi_dsd_queue_ahead(self.0) }
    }
    fn drained(&self) -> bool {
        unsafe { hifi_dsd_queue_drained(self.0) == 1 }
    }
    fn gaps(&self) -> u32 {
        unsafe { hifi_dsd_queue_gaps(self.0) }
    }
    fn live_blocks(&self) -> usize {
        unsafe { hifi_dsd_queue_live_blocks(self.0) }
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        unsafe { hifi_dsd_queue_free(self.0) }
    }
}

/// The stereo byte pair at position `index` of the stream written after cut
/// number `gen`. Every (gen, index) gives a different-looking pair, so lost,
/// repeated or misplaced bytes show up.
fn pair(gen: u32, index: u64) -> (u8, u8) {
    let mut x = (u64::from(gen) << 40) ^ index ^ 0x9E37_79B9_7F4A_7C15;
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x as u8, (x >> 8) as u8)
}

fn stream(gen: u32, from: u64, pairs: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(pairs * 2);
    for i in 0..pairs as u64 {
        let (l, r) = pair(gen, from + i);
        out.push(l);
        out.push(r);
    }
    out
}

fn assert_stream(l: &[u8], r: &[u8], gen: u32, from: u64) {
    assert_eq!(l.len(), r.len());
    for i in 0..l.len() {
        assert_eq!(
            (l[i], r[i]),
            pair(gen, from + i as u64),
            "gen {gen} index {}",
            from + i as u64
        );
    }
}

#[test]
fn bytes_come_out_in_order_split_by_channel() {
    let q = Queue::new(8, 4);
    assert_eq!(q.ahead(), 0);
    assert!(
        !q.drained(),
        "an empty queue that never held audio is not 'drained'"
    );
    assert_eq!(q.read(16).0.len(), 0);

    q.append(&stream(0, 0, 5));
    assert_eq!(q.ahead(), 5);
    q.append(&stream(0, 5, 30)); // crosses several 8-pair blocks
    assert_eq!(q.ahead(), 35);

    let (l, r) = q.read(3);
    assert_stream(&l, &r, 0, 0);
    assert_eq!(l.len(), 3);
    assert_eq!(q.ahead(), 32);

    let (l, r) = q.read(100);
    assert_eq!(l.len(), 32, "a short read returns what is there");
    assert_stream(&l, &r, 0, 3);
    assert_eq!(q.ahead(), 0);
    assert!(q.drained());

    // More audio behind a drained queue plays from its first byte.
    q.append(&stream(0, 35, 9));
    assert!(!q.drained());
    let (l, r) = q.read(9);
    assert_stream(&l, &r, 0, 35);
}

#[test]
fn a_peek_does_not_move_the_read_position() {
    let q = Queue::new(8, 4);
    q.append(&stream(0, 0, 20));
    let mut l = [0u8; 12];
    let mut r = [0u8; 12];
    assert_eq!(q.read_into(&mut l, &mut r, false), 12);
    assert_stream(&l, &r, 0, 0);
    assert_eq!(q.ahead(), 20);
    // Blocks passed over by a peek must still be there afterwards.
    q.append(&stream(0, 20, 1));
    let (l, r) = q.read(21);
    assert_stream(&l, &r, 0, 0);
    assert_eq!(l.len(), 21);
}

#[test]
fn one_channel_may_be_left_out() {
    let q = Queue::new(8, 4);
    q.append(&stream(0, 0, 10));
    let mut l = [0u8; 10];
    let got = unsafe { hifi_dsd_queue_read(q.0, l.as_mut_ptr(), std::ptr::null_mut(), 10, 1) };
    assert_eq!(got, 10);
    for (i, b) in l.iter().enumerate() {
        assert_eq!(*b, pair(0, i as u64).0);
    }
}

#[test]
fn a_cut_drops_unread_audio_and_restarts_with_the_new_bytes() {
    let q = Queue::new(8, 4);
    q.append(&stream(0, 0, 50));
    let (l, r) = q.read(10);
    assert_stream(&l, &r, 0, 0);

    q.cut(&stream(1, 0, 20));
    assert_eq!(q.ahead(), 20, "only the new bytes count after a cut");
    assert!(!q.drained());
    q.append(&stream(1, 20, 5));
    let (l, r) = q.read(100);
    assert_eq!(l.len(), 25);
    assert_stream(&l, &r, 1, 0);
    assert!(q.drained());

    // Two cuts with no read in between: only the last one is ever heard.
    q.cut(&stream(2, 0, 30));
    q.cut(&stream(3, 0, 7));
    assert_eq!(q.ahead(), 7);
    let (l, r) = q.read(100);
    assert_eq!(l.len(), 7);
    assert_stream(&l, &r, 3, 0);
}

#[test]
fn played_blocks_are_freed_so_memory_stays_bounded() {
    let q = Queue::new(16, 2);
    let mut written = 0u64;
    let mut read = 0u64;
    for round in 0..2_000 {
        q.append(&stream(0, written, 100));
        written += 100;
        let (l, r) = q.read(100);
        assert_stream(&l, &r, 0, read);
        read += l.len() as u64;
        if round % 50 == 0 {
            // 100 pairs queued at most: 7 blocks of 16, the one being read,
            // and two pooled.
            assert!(q.live_blocks() <= 12, "blocks alive: {}", q.live_blocks());
        }
    }
    assert_eq!(read, written);

    // A cut chain is freed once the reader has moved to the new one.
    q.append(&stream(0, written, 1_000));
    q.cut(&stream(1, 0, 4));
    assert!(
        q.live_blocks() > 60,
        "old chain is kept until the reader switches"
    );
    let (l, _) = q.read(4);
    assert_eq!(l.len(), 4);
    q.reclaim();
    assert!(q.live_blocks() <= 4, "blocks alive: {}", q.live_blocks());
}

#[test]
fn running_dry_in_the_middle_is_counted_but_the_end_of_a_track_is_not() {
    let q = Queue::new(8, 4);
    assert_eq!(q.read(10).0.len(), 0); // nothing queued yet: not a gap
    q.append(&stream(0, 0, 10));
    assert_eq!(q.read(10).0.len(), 10);
    assert_eq!(q.gaps(), 0);
    assert_eq!(q.read(10).0.len(), 0); // ran dry
    assert_eq!(q.read(10).0.len(), 0);
    assert_eq!(
        q.gaps(),
        0,
        "dry at the end is not a gap until more audio follows"
    );
    q.append(&stream(0, 10, 4));
    assert_eq!(q.read(10).0.len(), 4);
    assert_eq!(q.gaps(), 1);
    // A cut is a deliberate restart, not a gap.
    assert_eq!(q.read(10).0.len(), 0);
    q.cut(&stream(1, 0, 4));
    assert_eq!(q.read(10).0.len(), 4);
    assert_eq!(q.gaps(), 1);
}

/// Tiny deterministic generator for the stress test.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A feeder thread appends and cuts while a reader thread reads, as the engine
/// and the driver callback do. The reader checks every byte: within one cut
/// generation the stream must be continuous, and a switch may only go to the
/// start of a later generation. At the end nothing of the last generation may
/// be missing.
fn stress(block_pairs: usize, pool_blocks: usize, total_pairs: u64, seed: u64) {
    let q = Arc::new(Queue::new(block_pairs, pool_blocks));
    // Highest generation the feeder has announced, and how long each one got.
    let announced = Arc::new(AtomicU32::new(0));
    let final_len = Arc::new(AtomicU64::new(0));
    let done = Arc::new(AtomicBool::new(false));
    // Set when the reader thread ends for any reason, a failed check included,
    // so the feeder does not wait for ever on a reader that is gone.
    let reader_gone = Arc::new(AtomicBool::new(false));
    struct Gone(Arc<AtomicBool>);
    impl Drop for Gone {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let max_ahead = (block_pairs * 40).max(4096);

    let feeder = {
        let q = q.clone();
        let announced = announced.clone();
        let final_len = final_len.clone();
        let done = done.clone();
        let reader_gone = reader_gone.clone();
        // If the feeder fails, let the reader drain what is queued and stop.
        let feeder_gone = Gone(done.clone());
        std::thread::spawn(move || {
            let _feeder_gone = feeder_gone;
            let mut rng = Lcg(seed);
            let mut gen = 0u32;
            let mut index = 0u64;
            let mut sent = 0u64;
            let mut peak_blocks = 0usize;
            while sent < total_pairs {
                let waiting = std::time::Instant::now();
                while q.ahead() > max_ahead {
                    assert!(
                        !reader_gone.load(Ordering::SeqCst),
                        "the reader stopped with audio still queued"
                    );
                    assert!(
                        waiting.elapsed() < std::time::Duration::from_secs(20),
                        "queued audio is not being read: ahead() = {}",
                        q.ahead()
                    );
                    std::thread::yield_now();
                }
                let n = 1 + rng.below(block_pairs as u64 * 3) as usize;
                if rng.below(40) == 0 {
                    gen += 1;
                    index = 0;
                    // Announce first: the reader may see the cut at once.
                    announced.store(gen, Ordering::SeqCst);
                    q.cut(&stream(gen, 0, n));
                } else {
                    q.append(&stream(gen, index, n));
                }
                index += n as u64;
                sent += n as u64;
                peak_blocks = peak_blocks.max(q.live_blocks());
            }
            final_len.store(index, Ordering::SeqCst);
            done.store(true, Ordering::SeqCst);
            (gen, peak_blocks)
        })
    };

    let reader = {
        let q = q.clone();
        let announced = announced.clone();
        let done = done.clone();
        let gone = Gone(reader_gone.clone());
        std::thread::spawn(move || {
            let _gone = gone;
            let mut rng = Lcg(seed ^ 0xABCD_EF01);
            // Streams the bytes read so far could belong to: (generation, next index).
            // More than one only while the first pairs after a cut are ambiguous.
            let mut candidates: Vec<(u32, u64)> = vec![(0, 0)];
            let mut l = vec![0u8; block_pairs * 2 + 64];
            let mut r = vec![0u8; block_pairs * 2 + 64];
            let mut total = 0u64;
            let mut dry_after_done = 0;
            loop {
                let want = 1 + rng.below(l.len() as u64 - 1) as usize;
                let finished = done.load(Ordering::SeqCst);
                let newest = announced.load(Ordering::SeqCst);
                let got = q.read_into(&mut l[..want], &mut r[..want], true);
                if got == 0 {
                    if finished {
                        dry_after_done += 1;
                        if dry_after_done > 2 {
                            break;
                        }
                    }
                    std::thread::yield_now();
                    continue;
                }
                // A cut takes effect only at the start of a read, and only to a
                // later generation. The feeder announces a generation before
                // it cuts, so `late` covers every one this read can have seen.
                let late = announced.load(Ordering::SeqCst).max(newest);
                let lowest = candidates.iter().map(|c| c.0).min().unwrap();
                for gen in lowest + 1..=late {
                    if !candidates.contains(&(gen, 0)) {
                        candidates.push((gen, 0));
                    }
                }
                for i in 0..got {
                    candidates.retain_mut(|(gen, index)| {
                        let ok = pair(*gen, *index) == (l[i], r[i]);
                        *index += 1;
                        ok
                    });
                    assert!(
                        !candidates.is_empty(),
                        "byte {i} of a {got}-pair read (total {total}) fits no stream"
                    );
                }
                total += got as u64;
            }
            (candidates, total)
        })
    };

    // Reader first: when it failed, its message is the one that explains why.
    let reader = reader.join();
    let feeder = feeder.join();
    let (candidates, total) = reader.unwrap_or_else(|e| std::panic::resume_unwind(e));
    let (last_gen, peak_blocks) = feeder.unwrap_or_else(|e| std::panic::resume_unwind(e));
    assert!(total > 0);
    assert!(
        candidates.contains(&(last_gen, final_len.load(Ordering::SeqCst))),
        "the last stream was not read to its end: {candidates:?}, want ({last_gen}, {})",
        final_len.load(Ordering::SeqCst)
    );
    assert_eq!(q.ahead(), 0);
    assert!(q.drained());
    q.reclaim();
    assert!(
        q.live_blocks() <= pool_blocks + 2,
        "blocks left: {}",
        q.live_blocks()
    );
    // Pacing holds the feeder near `max_ahead`; a leak would blow past this.
    let bound = (max_ahead / block_pairs + 8) * 3 + pool_blocks;
    assert!(peak_blocks <= bound, "peak blocks {peak_blocks} > {bound}");
}

#[test]
fn feeder_and_reader_threads_never_lose_or_repeat_a_byte() {
    // Small blocks put a block boundary, a free and a reuse in nearly every call.
    stress(7, 3, 2_000_000, 1);
    stress(64, 0, 4_000_000, 2);
    // The size the player uses.
    stress(64 * 1024, 32, 60_000_000, 3);
}
