//! Turn damage into the regions a frame repaints.
use crate::core::Rectangle;

/// Damage closer than this, in logical pixels, is drawn as one region.
const GAP: f32 = 8.0;

/// Rounds `damage`, in logical pixels, out to whole physical pixels and
/// merges it into disjoint rectangles inside a surface of `width` by `height`
/// physical pixels.
///
/// Rectangles that overlap would be repainted once for each, so the result is
/// a y-banded region in the manner of pixman: every band holds sorted,
/// disjoint x-spans, and runs of bands with the same spans are coalesced into
/// one rectangle each. Spans closer than [`GAP`], horizontally or vertically,
/// are joined: past a point, one more region to set up costs more than the
/// few extra pixels it would have spared.
///
/// When the region covers most of the surface, it becomes the whole surface,
/// which is drawn in one pass with no per-region work at all.
pub fn from_damage(
    damage: &[Rectangle],
    scale_factor: f32,
    width: u32,
    height: u32,
) -> Vec<Rectangle<u32>> {
    let gap = (GAP * scale_factor).round() as u32;
    let rects: Vec<[u32; 4]> = damage
        .iter()
        .filter_map(|region| {
            let region = *region * scale_factor;

            if [region.x, region.y, region.width, region.height]
                .iter()
                .any(|value| value.is_nan())
            {
                return None;
            }

            let left = region.x.floor().max(0.0) as u32;
            let top = region.y.floor().max(0.0) as u32;
            let right = (region.x + region.width).ceil().min(width as f32);
            let bottom = (region.y + region.height).ceil().min(height as f32);

            if right <= left as f32 || bottom <= top as f32 {
                return None;
            }

            Some([left, top, right as u32, bottom as u32])
        })
        .collect();

    let mut edges: Vec<u32> = rects
        .iter()
        .flat_map(|&[_, top, _, bottom]| [top, bottom])
        .collect();
    edges.sort_unstable();
    edges.dedup();

    let mut regions: Vec<Rectangle<u32>> = Vec::new();
    // The rectangles the latest band went into, which the next band may
    // extend downwards.
    let mut previous = 0..0;
    let mut spans: Vec<(u32, u32)> = Vec::new();

    for band in edges.windows(2) {
        let (top, bottom) = (band[0], band[1]);

        spans.clear();
        spans.extend(
            rects
                .iter()
                .filter(|rect| rect[1] < bottom && rect[3] > top)
                .map(|rect| (rect[0], rect[2])),
        );

        if spans.is_empty() {
            continue;
        }

        spans.sort_unstable();

        let mut merged = 0;
        for i in 0..spans.len() {
            let (left, right) = spans[i];

            if merged > 0 && left <= spans[merged - 1].1 + gap {
                spans[merged - 1].1 = spans[merged - 1].1.max(right);
            } else {
                spans[merged] = (left, right);
                merged += 1;
            }
        }
        spans.truncate(merged);

        let extends = {
            let above = &regions[previous.clone()];

            above.len() == spans.len()
                && above.iter().zip(&spans).all(|(region, &(left, right))| {
                    region.x == left
                        && region.x + region.width == right
                        && region.y + region.height + gap >= top
                })
        };

        if extends {
            for region in &mut regions[previous.clone()] {
                region.height = bottom - region.y;
            }
        } else {
            let start = regions.len();

            regions.extend(spans.iter().map(|&(left, right)| Rectangle {
                x: left,
                y: top,
                width: right - left,
                height: bottom - top,
            }));

            previous = start..regions.len();
        }
    }

    let area: u64 = regions
        .iter()
        .map(|region| u64::from(region.width) * u64::from(region.height))
        .sum();
    let surface = u64::from(width) * u64::from(height);

    if area * 4 >= surface * 3 {
        return vec![Rectangle {
            x: 0,
            y: 0,
            width,
            height,
        }];
    }

    regions
}

/// Replaces every two of `regions` that overlap with the smallest rectangle
/// holding both, until none overlap. Returns whether it merged any.
pub fn merge_overlapping(regions: &mut Vec<Rectangle<u32>>) -> bool {
    let overlap = |a: &Rectangle<u32>, b: &Rectangle<u32>| {
        a.x < b.x + b.width
            && b.x < a.x + a.width
            && a.y < b.y + b.height
            && b.y < a.y + a.height
    };
    let mut merged = false;
    let mut i = 0;

    while i < regions.len() {
        let Some(j) =
            (i + 1..regions.len()).find(|&j| overlap(&regions[i], &regions[j]))
        else {
            i += 1;
            continue;
        };

        let (a, b) = (regions[i], regions.swap_remove(j));
        let (left, top) = (a.x.min(b.x), a.y.min(b.y));
        let right = (a.x + a.width).max(b.x + b.width);
        let bottom = (a.y + a.height).max(b.y + b.height);

        regions[i] = Rectangle {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        };
        merged = true;
        // The grown region may now overlap one already passed.
        i = 0;
    }

    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rectangle {
        Rectangle {
            x,
            y,
            width,
            height,
        }
    }

    fn disjoint(regions: &[Rectangle<u32>]) -> bool {
        regions.iter().enumerate().all(|(i, a)| {
            regions[i + 1..].iter().all(|b| {
                a.x + a.width <= b.x
                    || b.x + b.width <= a.x
                    || a.y + a.height <= b.y
                    || b.y + b.height <= a.y
            })
        })
    }

    #[test]
    fn overlapping_damage_becomes_disjoint() {
        let damage = [
            rect(10.0, 10.0, 50.0, 50.0),
            rect(30.0, 30.0, 50.0, 50.0),
            rect(200.0, 10.0, 10.0, 10.0),
        ];

        let regions = from_damage(&damage, 1.0, 1000, 1000);

        assert!(disjoint(&regions));
        let area: u32 = regions.iter().map(|r| r.width * r.height).sum();
        assert_eq!(area, 50 * 50 * 2 - 30 * 30 + 10 * 10);
    }

    #[test]
    fn merges_regions_until_none_overlap() {
        let region = |x, y, width, height| Rectangle {
            x,
            y,
            width,
            height,
        };
        // A chain: each merge grows a region into the next one. The last
        // stays apart.
        let mut regions = vec![
            region(0, 0, 10, 10),
            region(60, 0, 10, 30),
            region(5, 5, 10, 20),
            region(14, 20, 50, 5),
            region(100, 100, 5, 5),
        ];

        assert!(merge_overlapping(&mut regions));
        assert!(disjoint(&regions));
        regions.sort_by_key(|region| region.x);
        assert_eq!(regions, vec![region(0, 0, 70, 30), region(100, 100, 5, 5)]);
        assert!(!merge_overlapping(&mut regions));
    }

    #[test]
    fn rounds_out_to_physical_pixels_and_clips() {
        let regions =
            from_damage(&[rect(-5.0, 1.25, 10.5, 2.0)], 2.0, 100, 100);

        assert_eq!(
            regions,
            vec![Rectangle {
                x: 0,
                y: 2,
                width: 11,
                height: 5,
            }]
        );
    }

    #[test]
    fn coalesces_bands_and_closes_small_gaps() {
        // Two rows of two cells each.
        let cells = |spacing: f32| {
            [
                rect(0.0, 0.0, 10.0, 10.0),
                rect(10.0 + spacing, 0.0, 10.0, 10.0),
                rect(0.0, 10.0 + spacing, 10.0, 10.0),
                rect(10.0 + spacing, 10.0 + spacing, 10.0, 10.0),
            ]
        };

        assert_eq!(
            from_damage(&cells(4.0), 1.0, 1000, 1000),
            vec![Rectangle {
                x: 0,
                y: 0,
                width: 24,
                height: 24,
            }]
        );
        assert_eq!(from_damage(&cells(20.0), 1.0, 1000, 1000).len(), 4);
    }

    #[test]
    fn mostly_damaged_surface_is_redrawn_whole() {
        let regions = from_damage(&[rect(0.0, 0.0, 90.0, 90.0)], 1.0, 100, 100);

        assert_eq!(
            regions,
            vec![Rectangle {
                x: 0,
                y: 0,
                width: 100,
                height: 100,
            }]
        );
    }

    #[test]
    fn empty_and_degenerate_damage_draws_nothing() {
        assert!(from_damage(&[], 1.0, 100, 100).is_empty());
        assert!(
            from_damage(&[rect(10.0, 10.0, 0.0, 5.0)], 1.0, 100, 100)
                .is_empty()
        );
        assert!(
            from_damage(&[rect(f32::NAN, 0.0, 5.0, 5.0)], 1.0, 100, 100)
                .is_empty()
        );
    }
}
