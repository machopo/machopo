//! Where the parts of a file are that can be read by themselves.

/// Where in the file a time of the track is: a part of it starts there, and all
/// from that time on is after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) tick: u64,
    pub(crate) byte: u64,
}

/// Those that were come by, and those that the file says.
#[derive(Debug)]
pub(crate) struct Places {
    first: Place,
    /// The others, one after the other.
    more: Vec<Place>,
}

impl Places {
    /// `first` is where all of the track starts.
    pub(crate) fn new(first: Place) -> Self {
        Self {
            first,
            more: Vec::new(),
        }
    }

    pub(crate) fn know(&mut self, place: Place) {
        let found = self
            .more
            .binary_search_by_key(&place.tick, |place| place.tick);
        match found {
            // The later of two is nearer to what is there.
            Ok(at) => {
                if let Some(known) = self.more.get_mut(at) {
                    known.byte = known.byte.max(place.byte);
                }
            }
            Err(at) => self.more.insert(at, place),
        }
    }

    /// The same, of many at once.
    pub(crate) fn know_all(&mut self, places: impl Iterator<Item = Place>) {
        self.more.extend(places);
        self.more.sort_by_key(|place| (place.tick, place.byte));
    }

    pub(crate) fn first(&self) -> Place {
        self.first
    }

    pub(crate) fn last(&self) -> Place {
        *self.more.last().unwrap_or(&self.first)
    }

    /// The last one that isn't after `tick`, or the one so many before that.
    pub(crate) fn before(&self, tick: u64, back: usize) -> Place {
        let after = self.more.partition_point(|place| place.tick <= tick);
        let at = after.checked_sub(back.saturating_add(1));
        let place = at.and_then(|at| self.more.get(at));
        place.copied().unwrap_or(self.first)
    }
}
