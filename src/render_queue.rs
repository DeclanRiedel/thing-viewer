//! Keep one render in flight and one latest destination. Completed pages can be
//! displayed while key repeat changes the destination, without rewinding intent.

use crate::{controls::View, pdf::Request};
use std::path::PathBuf;

#[derive(Default)]
pub struct RenderQueue {
    generation: u64,
    pending: Option<Request>,
    in_flight: Option<Request>,
    displayed: Option<Request>,
}

pub enum Schedule {
    Unchanged,
    Queued,
    Start(Request),
}

pub struct Completion {
    pub present: bool,
    pub next: Option<Request>,
}

impl RenderQueue {
    pub fn invalidate(&mut self) {
        self.displayed = None;
    }
    pub fn cancel(&mut self) {
        self.pending = None;
        self.displayed = None;
    }
    pub fn pending(&self) -> Option<&Request> {
        self.pending.as_ref()
    }

    pub fn request(&mut self, path: PathBuf, view: View, width: i32) -> Schedule {
        if self
            .pending
            .as_ref()
            .or(self.displayed.as_ref())
            .is_some_and(|request| {
                request.path == path && request.view == view && request.width == width
            })
        {
            return Schedule::Unchanged;
        }
        self.generation += 1;
        let request = Request {
            generation: self.generation,
            path,
            view,
            width,
        };
        self.pending = Some(request.clone());
        if self.in_flight.is_some() {
            Schedule::Queued
        } else {
            self.in_flight = Some(request.clone());
            Schedule::Start(request)
        }
    }

    pub fn complete(&mut self, generation: u64, success: bool) -> Option<Completion> {
        if self.in_flight.as_ref()?.generation != generation {
            return None;
        }
        let finished = self.in_flight.take()?;
        let target = self.pending.as_ref()?;
        let latest = target.generation == generation;
        let same_document = target.path == finished.path;
        let present = if success { same_document } else { latest };
        if success && same_document {
            self.displayed = Some(finished);
        }
        if latest {
            self.pending = None;
        }
        let next = self.pending.clone();
        self.in_flight = next.clone();
        Some(Completion { present, next })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(schedule: Schedule) -> Request {
        let Schedule::Start(request) = schedule else {
            panic!("render was not dispatched");
        };
        request
    }
    fn view(page: u32) -> View {
        View {
            page,
            ..View::default()
        }
    }

    #[test]
    fn rapid_paging_shows_progress_and_coalesces_to_the_last_destination() {
        let mut queue = RenderQueue::default();
        let first = start(queue.request("a.pdf".into(), view(0), 100));
        assert!(queue.complete(first.generation, true).unwrap().present);
        let running = start(queue.request("a.pdf".into(), view(1), 100));
        let mut target = view(1);
        for _ in 0..500 {
            target.turn(1, 80);
            let update = queue.request("a.pdf".into(), target, 100);
            assert!(!matches!(update, Schedule::Start(_)));
        }
        let completed = queue.complete(running.generation, true).unwrap();
        assert!(
            completed.present,
            "in-flight page must remain visible during key repeat"
        );
        let last = completed.next.unwrap();
        assert_eq!(last.view.page, 79);
        assert_eq!(queue.pending().unwrap().view.page, 79);
        assert_eq!(queue.displayed.as_ref().unwrap().view.page, 1);
        let done = queue.complete(last.generation, true).unwrap();
        assert!(done.present && done.next.is_none() && queue.pending().is_none());
        for _ in 0..500 {
            assert!(matches!(
                queue.request("a.pdf".into(), target, 100),
                Schedule::Unchanged
            ));
        }
    }

    #[test]
    fn reversing_direction_and_resizing_do_not_rewind_requested_position() {
        let mut queue = RenderQueue::default();
        let running = start(queue.request("a.pdf".into(), view(10), 100));
        queue.request("a.pdf".into(), view(50), 100);
        let mut target = queue.pending().unwrap().view;
        target.turn(-1, 80);
        queue.request("a.pdf".into(), target, 200);
        let next = queue
            .complete(running.generation, true)
            .unwrap()
            .next
            .unwrap();
        assert_eq!(next.view.page, 49);
        assert_eq!(next.width, 200);
    }

    #[test]
    fn stale_documents_and_failed_opens_do_not_replace_the_visible_reader() {
        let mut queue = RenderQueue::default();
        let first = start(queue.request("a.pdf".into(), view(5), 100));
        queue.complete(first.generation, true);
        let running = start(queue.request("a.pdf".into(), view(7), 100));
        queue.request("missing.pdf".into(), view(0), 100);
        let completed = queue.complete(running.generation, true).unwrap();
        assert!(!completed.present);
        let opening = completed.next.unwrap();
        assert!(queue.complete(opening.generation, false).unwrap().present);
        assert!(queue.pending().is_none());
        assert_eq!(queue.displayed.as_ref().unwrap().view.page, 5);
        assert!(matches!(
            queue.request("a.pdf".into(), view(6), 100),
            Schedule::Start(_)
        ));
    }

    #[test]
    fn duplicate_replies_cannot_complete_another_request() {
        let mut queue = RenderQueue::default();
        let first = start(queue.request("a.pdf".into(), view(0), 100));
        assert!(queue.complete(first.generation + 1, true).is_none());
        queue.complete(first.generation, true);
        let next = start(queue.request("a.pdf".into(), view(1), 100));
        assert!(queue.complete(first.generation, true).is_none());
        assert!(queue.complete(next.generation, true).unwrap().present);
    }

    #[test]
    fn cancelled_pdf_load_cannot_overwrite_word_or_block_a_later_pdf() {
        let mut queue = RenderQueue::default();
        let old = start(queue.request("old.pdf".into(), view(0), 100));
        queue.cancel();
        assert!(queue.complete(old.generation, true).is_none());
        let next = start(queue.request("next.pdf".into(), view(0), 100));
        queue.cancel();
        queue.request("last.pdf".into(), view(3), 100);
        let completed = queue.complete(next.generation, true).unwrap();
        assert!(!completed.present);
        let last = completed.next.unwrap();
        assert_eq!(last.path, PathBuf::from("last.pdf"));
        assert!(queue.complete(last.generation, true).unwrap().present);
    }
}
