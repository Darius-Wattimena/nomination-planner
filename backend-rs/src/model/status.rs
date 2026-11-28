named_enum! {
    /// Where a beatmap is on its way to being ranked
    pub enum BeatmapStatus {
        Qualified = "Qualified",
        Nominated = "Nominated",
        Disqualified = "Disqualified",
        Reset = "Reset",
        Pending = "Pending",
        Ranked = "Ranked",
        Graved = "Graved",
        Unfinished = "Unfinished",
    }
}

impl BeatmapStatus {
    /// The number `beatmaps2` stores, which is also the order of the planner: qualified first, unfinished last
    pub const fn priority(self) -> i32 {
        match self {
            BeatmapStatus::Qualified => 1,
            BeatmapStatus::Nominated => 2,
            BeatmapStatus::Disqualified => 3,
            BeatmapStatus::Reset => 4,
            BeatmapStatus::Pending => 5,
            BeatmapStatus::Ranked => 6,
            BeatmapStatus::Graved => 7,
            BeatmapStatus::Unfinished => 8,
        }
    }

    pub const fn from_priority(priority: i32) -> Option<Self> {
        match priority {
            1 => Some(BeatmapStatus::Qualified),
            2 => Some(BeatmapStatus::Nominated),
            3 => Some(BeatmapStatus::Disqualified),
            4 => Some(BeatmapStatus::Reset),
            5 => Some(BeatmapStatus::Pending),
            6 => Some(BeatmapStatus::Ranked),
            7 => Some(BeatmapStatus::Graved),
            8 => Some(BeatmapStatus::Unfinished),
            _ => None,
        }
    }

    /// Neither ranked nor in the graveyard, so it is shown on the planner
    pub const fn is_in_progress(self) -> bool {
        !matches!(self, BeatmapStatus::Ranked | BeatmapStatus::Graved)
    }
}

named_enum! {
    /// The pages of beatmaps of the website
    pub enum BeatmapPage {
        Pending = "PENDING",
        Ranked = "RANKED",
        Graveyard = "GRAVEYARD",
    }
}

impl BeatmapPage {
    /// Whether beatmaps with this status are shown on this page
    pub const fn shows(self, status: BeatmapStatus) -> bool {
        match self {
            BeatmapPage::Pending => status.is_in_progress(),
            BeatmapPage::Ranked => matches!(status, BeatmapStatus::Ranked),
            BeatmapPage::Graveyard => matches!(status, BeatmapStatus::Graved),
        }
    }

    /// The statuses of the beatmaps shown on this page
    pub fn statuses(self) -> impl Iterator<Item = BeatmapStatus> {
        BeatmapStatus::ALL
            .iter()
            .copied()
            .filter(move |status| self.shows(*status))
    }
}

named_enum! {
    /// How many beatmaps a page of the website has
    pub enum PageLimit {
        Ten = "TEN",
        Twenty = "TWENTY",
        Fifty = "FIFTY",
    }
}

impl PageLimit {
    pub const fn size(self) -> usize {
        match self {
            PageLimit::Ten => 10,
            PageLimit::Twenty => 20,
            PageLimit::Fifty => 50,
        }
    }
}
