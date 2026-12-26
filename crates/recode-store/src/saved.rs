//! The saved conversations a person chooses from.

use crate::query::ReelQuery;
use crate::reel::{ReelEntry, ReelPage};
use crate::store::{Result, Store};
use crate::takes::Take;

impl Store {
    /// The newest `limit` conversations that `wanted` accepts, in the order of a listing. One without
    /// a message is left out: the terminal saves one each time it starts, and there is nothing to
    /// open in it.
    pub fn saved_conversations(
        &self,
        limit: usize,
        mut wanted: impl FnMut(&Take) -> bool,
    ) -> Result<Vec<Take>> {
        let written = |take: &Take| take.message_count > 0 && wanted(take);
        let found = self.reel_where(&ReelQuery::default(), limit, written)?;
        Ok(found.into_iter().map(|entry| entry.take).collect())
    }

    /// The first `limit` matches of `query` that `wanted` accepts, in the order of [`Store::reel`].
    ///
    /// `wanted` can ask what a query cannot, such as whether two paths are the same folder. So more
    /// matches are read until there are enough, or no more. What `wanted` refuses must not hide what
    /// it accepts.
    pub fn reel_where(
        &self,
        query: &ReelQuery,
        limit: usize,
        mut wanted: impl FnMut(&Take) -> bool,
    ) -> Result<Vec<ReelEntry>> {
        // With text, each match also costs the making of its snippet.
        let first = if query.has_text() { 2 * limit } else { 500 };
        let mut page = ReelPage::first(u32::try_from(first).unwrap_or(u32::MAX));
        loop {
            let entries = self.reel(query, &page)?;
            let all = entries.len() < page.limit as usize;
            let accepted = entries.into_iter().filter(|entry| wanted(&entry.take));
            let found: Vec<_> = accepted.take(limit).collect();
            if all || found.len() == limit {
                return Ok(found);
            }
            page.limit = page.limit.saturating_mul(4);
        }
    }
}
