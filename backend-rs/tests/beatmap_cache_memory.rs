//! How much memory the beatmap cache takes with all of osu!'s ranked history, about 65,000 beatmaps, measured by counting what
//! is allocated. The goal of the rewrite is under 100 MB for the whole backend (`docs/rust-rewrite.md`).
//!
//! The only test of this file, as the allocator counts for the whole test program. Run it with `--nocapture` to see the numbers.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering};

use bnplanner::model::{
    Beatmap, BeatmapGamemode, BeatmapNominator, BeatmapStatus, Gamemode, Id, Time,
};
use bnplanner::store::{BeatmapStore, stored_beatmap};
use common::TestDb;
use mongodb::bson::Document;

/// Counts the bytes in use, as asked for: what the allocator itself adds on top isn't counted
struct Counting;

static IN_USE: AtomicIsize = AtomicIsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        IN_USE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        IN_USE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        IN_USE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        IN_USE.fetch_add(
            new_size as isize - layout.size() as isize,
            Ordering::Relaxed,
        );
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const BEATMAPS: usize = 65_000;

/// Like a ranked beatmap of osu!'s history: text of typical lengths, mostly one gamemode with two nominators, some hybrids and
/// some with three nominators, a few notes, nominators and mappers among a few thousand people
fn generated(number: usize) -> Beatmap {
    let nominator = |offset: usize| {
        BeatmapNominator::new(
            Id::from(((number * 7 + offset * 13) % 3000) as i32 + 1_000_000),
            true,
        )
    };
    let modes = [
        Gamemode::Osu,
        Gamemode::Taiko,
        Gamemode::Fruits,
        Gamemode::Mania,
    ];
    let mut gamemodes = vec![BeatmapGamemode::new(
        modes[number % 4],
        vec![nominator(0), nominator(1)],
    )];
    if number.is_multiple_of(10) {
        gamemodes.push(BeatmapGamemode::new(
            modes[(number + 1) % 4],
            vec![nominator(2), nominator(3)],
        ));
    }
    if number % 20 == 1 {
        gamemodes[0].nominators = vec![nominator(0), nominator(1), nominator(4)].into();
    }
    let added = Time::from_millis(1_230_768_000_000 + number as i64 * 7_000_000);
    Beatmap {
        osu_id: Id::from(number as i32 + 1),
        artist: format!("Some Artist {number}").into(),
        title: format!("A Song Title Of Some Length {number}").into(),
        note: if number.is_multiple_of(50) {
            "Needs a second look".into()
        } else {
            "".into()
        },
        mapper: format!("Mapper {}", number % 9000).into(),
        mapper_id: Id::from((number % 9000) as i32 + 2_000_000),
        status: BeatmapStatus::Ranked,
        gamemodes: gamemodes.into(),
        date_added: added,
        date_updated: added.plus_seconds(86_400 * 30),
        date_ranked: Some(added.plus_seconds(86_400 * 30)),
        main_gamemodes: (number.is_multiple_of(10)).then(|| vec![modes[number % 4]].into()),
    }
}

#[tokio::test]
async fn should_keep_the_ranked_history_in_little_memory() {
    let test = TestDb::new().await;
    let collection = test.db.collection::<Document>("beatmaps2");
    let documents: Vec<Document> = (0..BEATMAPS)
        .map(|it| stored_beatmap::to_document(&generated(it)))
        .collect();
    for batch in documents.chunks(5_000) {
        collection.insert_many(batch).await.unwrap();
    }
    drop(documents);
    // Connected, so the connection's own buffers are there before measuring
    BeatmapStore::load(&test.db).await.unwrap();

    let before = IN_USE.load(Ordering::SeqCst);
    let store = BeatmapStore::load(&test.db).await.unwrap();
    let loaded = IN_USE.load(Ordering::SeqCst) - before;
    let sorted = store.sorted();
    let with_sorted = IN_USE.load(Ordering::SeqCst) - before;

    assert_eq!(store.len(), BEATMAPS);
    assert_eq!(sorted.len(), BEATMAPS);
    let per_beatmap = loaded as f64 / BEATMAPS as f64;
    println!(
        "{BEATMAPS} beatmaps: {:.1} MB, {per_beatmap:.0} bytes per beatmap ({} of them the struct); with the sorted view {:.1} MB, \
         {:.0} bytes per beatmap",
        loaded as f64 / 1e6,
        std::mem::size_of::<Beatmap>(),
        with_sorted as f64 / 1e6,
        with_sorted as f64 / BEATMAPS as f64,
    );
    // Well within the goal of the whole backend under 100 MB, and a warning when it grows
    assert!(per_beatmap < 600.0, "{per_beatmap:.0} bytes per beatmap");
}
