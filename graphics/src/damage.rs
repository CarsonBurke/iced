//! Compute the damage between frames.
use crate::core::{Point, Rectangle};

/// Diffs the damage regions given some previous and current primitives.
pub fn diff<T>(
    previous: &[T],
    current: &[T],
    bounds: impl Fn(&T) -> Vec<Rectangle>,
    diff: impl Fn(&T, &T) -> Vec<Rectangle>,
) -> Vec<Rectangle> {
    let damage = previous.iter().zip(current).flat_map(|(a, b)| diff(a, b));

    if previous.len() == current.len() {
        damage.collect()
    } else {
        let (smaller, bigger) = if previous.len() < current.len() {
            (previous, current)
        } else {
            (current, previous)
        };

        // Extend damage by the added/removed primitives
        damage
            .chain(bigger[smaller.len()..].iter().flat_map(bounds))
            .collect()
    }
}

/// Computes the damage regions given some previous and current primitives.
///
/// Primitives are paired by position, except that when one was added or
/// removed, the runs both lists share at their start and at their end are
/// left out first. Otherwise a primitive that appeared or went away would
/// shift every one after it out of step, and damage all of them.
pub fn list<T>(
    previous: &[T],
    current: &[T],
    bounds: impl Fn(&T) -> Vec<Rectangle>,
    are_equal: impl Fn(&T, &T) -> bool,
) -> Vec<Rectangle> {
    let (previous, current) = if previous.len() == current.len() {
        (previous, current)
    } else {
        let prefix = previous
            .iter()
            .zip(current)
            .take_while(|(a, b)| are_equal(a, b))
            .count();
        let suffix = previous[prefix..]
            .iter()
            .rev()
            .zip(current[prefix..].iter().rev())
            .take_while(|(a, b)| are_equal(a, b))
            .count();

        (
            &previous[prefix..previous.len() - suffix],
            &current[prefix..current.len() - suffix],
        )
    };

    diff(previous, current, &bounds, |a, b| {
        if are_equal(a, b) {
            vec![]
        } else {
            bounds(a).into_iter().chain(bounds(b)).collect()
        }
    })
}

/// Groups the given damage regions that are close together inside the given
/// bounds.
pub fn group(mut damage: Vec<Rectangle>, bounds: Rectangle) -> Vec<Rectangle> {
    const AREA_THRESHOLD: f32 = 20_000.0;

    damage.sort_by(|a, b| {
        a.center()
            .distance_slow(Point::ORIGIN)
            .total_cmp(&b.center().distance_slow(Point::ORIGIN))
    });

    let mut output = Vec::new();
    let mut scaled = damage
        .into_iter()
        .filter_map(|region| region.intersection(&bounds))
        .filter(|region| region.width >= 1.0 && region.height >= 1.0);

    if let Some(mut current) = scaled.next() {
        for region in scaled {
            let union = current.union(&region);

            if union.area() - current.area() - region.area() <= AREA_THRESHOLD {
                current = union;
            } else {
                output.push(current);
                current = region;
            }
        }

        output.push(current);
    }

    output
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Unit squares in a row, the `n`th at `x = n`.
    fn damage(previous: &[u32], current: &[u32]) -> Vec<f32> {
        let mut damage: Vec<f32> = list(
            previous,
            current,
            |&n| {
                vec![Rectangle::new(
                    Point::new(n as f32, 0.0),
                    [1.0, 1.0].into(),
                )]
            },
            |a, b| a == b,
        )
        .into_iter()
        .map(|rectangle| rectangle.x)
        .collect();
        damage.sort_by(f32::total_cmp);
        damage.dedup();
        damage
    }

    #[test]
    fn an_insertion_damages_only_itself() {
        assert_eq!(damage(&[0, 1, 3, 4], &[0, 1, 2, 3, 4]), [2.0]);
        assert_eq!(damage(&[0, 1, 2, 3, 4], &[0, 1, 3, 4]), [2.0]);
        assert_eq!(damage(&[1, 2], &[0, 1, 2]), [0.0]);
    }

    #[test]
    fn changes_between_the_shared_ends_are_paired_by_position() {
        assert_eq!(damage(&[0, 5, 6, 9], &[0, 7, 9]), [5.0, 6.0, 7.0]);
        assert_eq!(damage(&[0, 1], &[0, 1]), Vec::<f32>::new());
        assert_eq!(damage(&[0, 5], &[0, 6]), [5.0, 6.0]);
    }

    #[test]
    fn repeated_elements_never_overlap_the_ends() {
        // Prefix and suffix could each claim the middle 1s.
        assert_eq!(damage(&[1, 1, 1], &[1, 1]), [1.0]);
        assert_eq!(damage(&[1], &[1, 1, 1]), [1.0]);
    }
}
