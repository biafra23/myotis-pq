//! Verifier-only wasm wrapper around `aggregation::AggregateProof::verify`. No wasm-bindgen: raw C ABI exports.
use aggregation::{AggregateClaims, AggregateProof};

#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    let mut v = Vec::<u8>::with_capacity(len);
    let p = v.as_mut_ptr();
    std::mem::forget(v);
    p
}

/// # Safety
/// `ptr` must come from `alloc(len)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    drop(unsafe { Vec::from_raw_parts(ptr, 0, len) });
}

/// Compiles the aggregation guest (one-time setup the verifier needs). Returns its padded log size.
#[unsafe(no_mangle)]
pub extern "C" fn init() -> u32 {
    aggregation::unified_guest().prog.len().trailing_zeros()
}

/// 1: valid, 0: invalid, 2: undecodable proof bytes, 3: undecodable claims (public input).
/// # Safety
/// The pointers must be valid for the given lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn verify(proof_ptr: *const u8, proof_len: usize, claims_ptr: *const u8, claims_len: usize) -> u32 {
    let proof = unsafe { std::slice::from_raw_parts(proof_ptr, proof_len) };
    let claims = unsafe { std::slice::from_raw_parts(claims_ptr, claims_len) };
    let Some(proof) = AggregateProof::from_bytes(proof) else { return 2 };
    let Some(claims) = AggregateClaims::from_bytes(claims) else { return 3 };
    proof.verify(&claims) as u32
}

// Heap accounting: a counting wrapper around the default allocator, so the page can report the verifier's own
// peak heap separately from the (never-shrinking) wasm linear memory.
mod heap {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    pub static CUR: AtomicUsize = AtomicUsize::new(0);
    pub static PEAK: AtomicUsize = AtomicUsize::new(0);
    pub struct Counting;
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            let p = unsafe { System.alloc(l) };
            if !p.is_null() {
                let c = CUR.fetch_add(l.size(), Relaxed) + l.size();
                PEAK.fetch_max(c, Relaxed);
            }
            p
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            unsafe { System.dealloc(p, l) };
            CUR.fetch_sub(l.size(), Relaxed);
        }
        unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
            let q = unsafe { System.realloc(p, l, n) };
            if !q.is_null() {
                if n >= l.size() {
                    let c = CUR.fetch_add(n - l.size(), Relaxed) + n - l.size();
                    PEAK.fetch_max(c, Relaxed);
                } else {
                    CUR.fetch_sub(l.size() - n, Relaxed);
                }
            }
            q
        }
    }
}
#[global_allocator]
static GLOBAL: heap::Counting = heap::Counting;

/// Bytes currently allocated on the Rust heap.
#[unsafe(no_mangle)]
pub extern "C" fn heap_current() -> usize {
    heap::CUR.load(std::sync::atomic::Ordering::Relaxed)
}
/// Peak bytes allocated on the Rust heap since the last `heap_reset_peak`.
#[unsafe(no_mangle)]
pub extern "C" fn heap_peak() -> usize {
    heap::PEAK.load(std::sync::atomic::Ordering::Relaxed)
}
#[unsafe(no_mangle)]
pub extern "C" fn heap_reset_peak() {
    heap::PEAK.store(heap_current(), std::sync::atomic::Ordering::Relaxed);
}
