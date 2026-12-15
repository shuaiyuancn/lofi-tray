use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use lofi_tray::engine::Engine;

struct CountingAlloc;

static TRACKING: AtomicBool = AtomicBool::new(false);
static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if TRACKING.load(Ordering::Relaxed) {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if TRACKING.load(Ordering::Relaxed) {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[test]
fn render_makes_zero_heap_allocations_across_tune_changes() {
    const SR: u32 = 32_000;
    let mut eng = Engine::new(12345, SR);
    eng.set_rain(true);
    eng.set_crackle(true);

    let mut buf = vec![0.0f32; 4096 * 2];

    ALLOC_COUNT.store(0, Ordering::SeqCst);
    TRACKING.store(true, Ordering::SeqCst);

    // Render 300 seconds (~5 minutes, crossing at least 1 natural tune boundary).
    let total_chunks = (SR as usize * 300) / 4096;
    for i in 0..total_chunks {
        if i == 50 || i == 150 {
            eng.next_tune();
        }
        eng.render(&mut buf);
    }

    TRACKING.store(false, Ordering::SeqCst);
    let allocs = ALLOC_COUNT.load(Ordering::SeqCst);

    assert!(
        eng.tune_index() >= 2,
        "expected multiple tune transitions during render (tune_index={})",
        eng.tune_index()
    );
    assert_eq!(
        eng.dropped_events(),
        0,
        "no bar events should be dropped during render"
    );
    assert_eq!(
        allocs, 0,
        "Engine::render performed {allocs} heap allocations across tune changes"
    );
}
