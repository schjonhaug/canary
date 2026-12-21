//! Median time past (BIP 113): the clock consensus uses for time-based
//! timelocks.
//!
//! A block's median time past is the median of its own header time and those
//! of its 10 ancestors. It never goes back, miners cannot move it far, and it
//! runs about an hour behind wall clocks. A spend with a time-based timelock
//! is valid in the next block when the tip's median time past has reached the
//! timelock, whatever the tip's own header time or a server clock says.

use std::collections::HashMap;
use std::ops::RangeInclusive;

/// Blocks in a median time past: a block and its 10 ancestors.
const MEDIAN_TIME_SPAN: u32 = 11;

/// The block heights whose header times make up the median time past of the
/// block at `height`.
pub(crate) fn median_time_heights(height: u32) -> RangeInclusive<u32> {
    height.saturating_sub(MEDIAN_TIME_SPAN - 1)..=height
}

/// The median time past of the block at `height`, from header times by
/// height. `None` when `header_times` lacks a block of the median.
pub(crate) fn median_time_past(height: u32, header_times: &HashMap<u32, u64>) -> Option<u64> {
    let mut times: Vec<u64> = median_time_heights(height)
        .map(|height| header_times.get(&height).copied())
        .collect::<Option<_>>()?;
    times.sort_unstable();
    Some(times[times.len() / 2])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header_times(first_height: u32, times: &[u64]) -> HashMap<u32, u64> {
        (first_height..).zip(times.iter().copied()).collect()
    }

    #[test]
    fn median_of_a_block_and_its_ten_ancestors() {
        // Header times are not ordered: a later block may carry an earlier time.
        let times = header_times(
            90,
            &[
                1_000, 1_600, 1_200, 1_900, 1_300, 1_500, 1_400, 2_500, 1_700, 1_800, 9_999,
            ],
        );
        assert_eq!(median_time_heights(100), 90..=100);
        // Sorted, the sixth of the eleven times is 1,600: far from the tip's
        // own header time of 9,999.
        assert_eq!(median_time_past(100, &times), Some(1_600));
    }

    #[test]
    fn blocks_near_genesis_use_the_blocks_that_exist() {
        let times = header_times(0, &[10, 20, 30, 40]);
        assert_eq!(median_time_heights(3), 0..=3);
        assert_eq!(median_time_past(0, &times), Some(10));
        assert_eq!(median_time_past(2, &times), Some(20));
        // With an even count the upper middle is taken, as consensus does.
        assert_eq!(median_time_past(3, &times), Some(30));
    }

    #[test]
    fn a_missing_header_gives_no_median() {
        let mut times = header_times(90, &[1; 11]);
        times.remove(&95);
        assert_eq!(median_time_past(100, &times), None);
        assert_eq!(median_time_past(100, &HashMap::new()), None);
    }
}
