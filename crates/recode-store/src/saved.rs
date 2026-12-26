//! The saved conversations a person chooses from.

use crate::query::ReelQuery;
use crate::reel::ReelPage;
use crate::store::{Result, Store};
use crate::takes::Take;

impl Store {
    /// The newest `limit` conversations that `wanted` accepts, in the order of a listing. One without
    /// a message is left out: the terminal saves one each time it starts, and there is nothing to
    /// open in it.
    ///
    /// `wanted` can ask what a query cannot, such as whether two paths are the same folder. So more
    /// of the listing is read until there are enough, or no more. What `wanted` refuses must not
    /// hide what it accepts.
    pub fn saved_conversations(
        &self,
        limit: usize,
        mut wanted: impl FnMut(&Take) -> bool,
    ) -> Result<Vec<Take>> {
        let mut page = ReelPage::first(500);
        loop {
            let entries = self.reel(&ReelQuery::default(), &page)?;
            let all = entries.len() < page.limit as usize;
            let takes = entries.into_iter().map(|entry| entry.take);
            let found: Vec<_> = takes
                .filter(|take| take.message_count > 0 && wanted(take))
                .take(limit)
                .collect();
            if all || found.len() == limit {
                return Ok(found);
            }
            page.limit = page.limit.saturating_mul(4);
        }
    }
}
