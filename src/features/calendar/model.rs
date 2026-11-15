//! Gregorian calendar arithmetic, independent of the local clock and presentation.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Month {
    pub year: i32,
    pub month: u8,
}

impl Month {
    pub fn shifted(self, offset: i32) -> Self {
        let index = (self.year * 12 + i32::from(self.month) - 1 + offset).clamp(12, 9999 * 12 + 11);
        Self {
            year: index.div_euclid(12),
            month: (index.rem_euclid(12) + 1) as u8,
        }
    }

    pub fn days(self) -> u8 {
        match self.month {
            2 if self.year % 4 == 0 && (self.year % 100 != 0 || self.year % 400 == 0) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        }
    }

    /// Monday is zero. Gregorian calendar valid for the supported years 1–9999.
    pub fn first_weekday(self) -> u8 {
        let offsets = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
        let year = self.year - i32::from(self.month < 3);
        let sunday_first =
            (year + year / 4 - year / 100 + year / 400 + offsets[usize::from(self.month - 1)] + 1)
                % 7;
        ((sunday_first + 6) % 7) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leap_years_follow_century_rule() {
        assert_eq!(
            Month {
                year: 2000,
                month: 2
            }
            .days(),
            29
        );
        assert_eq!(
            Month {
                year: 1900,
                month: 2
            }
            .days(),
            28
        );
        assert_eq!(
            Month {
                year: 2024,
                month: 2
            }
            .days(),
            29
        );
        assert_eq!(
            Month {
                year: 2025,
                month: 2
            }
            .days(),
            28
        );
    }

    #[test]
    fn first_day_and_year_transitions() {
        let january = Month {
            year: 2024,
            month: 1,
        };
        assert_eq!(january.first_weekday(), 0);
        assert_eq!(
            january.shifted(-1),
            Month {
                year: 2023,
                month: 12
            }
        );
        assert_eq!(
            january.shifted(12),
            Month {
                year: 2025,
                month: 1
            }
        );
        assert_eq!(
            Month {
                year: 2026,
                month: 11
            }
            .first_weekday(),
            6
        );
    }

    #[test]
    fn navigation_stays_in_supported_range() {
        let first = Month { year: 1, month: 1 };
        let last = Month {
            year: 9999,
            month: 12,
        };
        assert_eq!(first.shifted(-1), first);
        assert_eq!(last.shifted(1), last);
    }
}
