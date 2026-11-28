use std::time::Duration;

use crate::osu::Clock;

/// The events newer than the last one handled, oldest first. `complete` is false when there were more events in between
/// than the pages could hold.
#[derive(Debug, Clone, PartialEq)]
pub struct Found<E> {
    pub events: Vec<E>,
    pub complete: bool,
}

/// Pages of events, newest first
pub trait Pages {
    type Event: Send;
    type Error;

    /// The events of a page, starting at 0, `None` when there are no more pages
    fn page(
        &mut self,
        index: usize,
    ) -> impl Future<Output = Result<Option<Vec<Self::Event>>, Self::Error>> + Send;

    fn id(event: &Self::Event) -> u64;
}

/// Reads pages of events, newest first, back to the last event handled, waiting a second between pages. Kotlin's
/// `EventPages`.
pub async fn find_newer<P: Pages>(
    clock: &dyn Clock,
    max_pages: usize,
    last: u64,
    pages: &mut P,
) -> Result<Found<P::Event>, P::Error> {
    let id = P::id;
    let mut newer = Vec::new();
    let mut complete = false;

    for index in 0..max_pages {
        if index > 0 {
            // Asking for one page after the other is fine, but not all at once
            clock.sleep(Duration::from_secs(1)).await;
        }

        let Some(events) = pages.page(index).await? else {
            complete = true;
            break;
        };
        let ended = events.is_empty() || events.iter().any(|it| id(it) <= last);
        newer.extend(events.into_iter().filter(|it| id(it) > last));
        if ended {
            complete = true;
            break;
        }
    }

    // A page can show an event again, when newer ones moved it to the next page
    newer.sort_by_key(id);
    newer.dedup_by_key(|it| id(it));
    Ok(Found {
        events: newer,
        complete,
    })
}
