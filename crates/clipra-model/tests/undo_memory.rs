//! What an undo step keeps (#256): what its command changed, and nothing else. The projects in
//! the undo history share every clip, transcript and link group that a command leaves as it was,
//! so a step on a one-hour captioned interview costs kilobytes instead of a copy of the whole
//! project (about 2.3 MB).
//!
//! This file holds one test, so that its counting allocator sees no other test's memory.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering};

use clipra_model::{ClipType, EditCaptionWord, EditCommand, EditHistory, Project, SetLayerMuted};

use common::{CAPTIONS, WORDS_PER_CAPTION, interview};

/// The system allocator, counting the bytes allocated and not yet freed.
struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let moved = unsafe { System.realloc(ptr, layout, new_size) };
        if !moved.is_null() {
            LIVE.fetch_add(
                new_size as isize - layout.size() as isize,
                Ordering::Relaxed,
            );
        }
        moved
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn live() -> isize {
    LIVE.load(Ordering::Relaxed)
}

const STEPS: usize = 100;

/// The most a step may keep. A copy of the clip list of each layer (8 bytes a clip) and of the
/// project's small fields is about 12 KiB here; a changed caption adds its clip.
const BOUND: isize = 32 * 1024;

#[test]
fn an_undo_step_keeps_only_what_its_command_changed() {
    let start = interview();
    assert_eq!(2, start.layers.len());
    let captions = &start.layers[1].clips;
    assert_eq!(CAPTIONS, captions.len());
    assert!(captions.iter().all(|c| c.r#type == ClipType::Caption));
    let caption_words: usize = captions
        .iter()
        .map(|c| c.caption.as_ref().map_or(0, |s| s.words.len()))
        .sum();
    assert_eq!(CAPTIONS * WORDS_PER_CAPTION, caption_words);
    assert_eq!(1, start.links.len());
    assert_eq!(CAPTIONS + 1, start.links[0].clip_ids.len());
    assert_eq!(1, start.transcripts.len());
    assert_eq!(
        CAPTIONS * WORDS_PER_CAPTION,
        start.transcripts[0].words.len()
    );
    let caption_ids: Vec<String> = captions.iter().map(|c| c.id.clone()).collect();

    // The layer's mute toggle, on and off again.
    let muting = kept_a_step(&start, |i| Box::new(SetLayerMuted::new("L1", i % 2 == 0)));
    // One caption word retyped, in a different caption each time.
    let retyping = kept_a_step(&start, |i| {
        Box::new(EditCaptionWord::new(caption_ids[i].clone(), 0, "fixed"))
    });
    println!("SetLayerMuted: {muting} B a step; EditCaptionWord: {retyping} B a step");
    assert!(muting < BOUND, "SetLayerMuted keeps {muting} B a step");
    assert!(
        retyping < BOUND,
        "EditCaptionWord keeps {retyping} B a step"
    );
}

/// The live memory an undo history of `start` grows by, a step, over `STEPS` steps of
/// `command(i)`. Each command must make a step, and undoing them all must give `start` back.
fn kept_a_step(start: &Project, command: impl Fn(usize) -> Box<dyn EditCommand>) -> isize {
    let mut history = EditHistory::new(start.clone());
    let before = live();
    for i in 0..STEPS {
        history.apply(command(i)).expect("the edit is allowed");
    }
    let grown = live() - before;
    for i in 0..STEPS {
        assert!(history.can_undo(), "only {i} of {STEPS} edits made a step");
        history.undo();
    }
    assert!(!history.can_undo(), "more steps than edits");
    assert!(
        **history.project() == *start,
        "undoing every step gives the project back"
    );
    grown / STEPS as isize
}
