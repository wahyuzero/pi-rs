use crate::component::Component;

pub const MAX_SAFE_INTEGER: f64 = 9007199254740991.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackAlign {
    Stretch,
    Start,
    Center,
    End,
}

impl StackAlign {
    pub fn from_str(value: Option<&str>) -> Option<Self> {
        match value {
            None => Some(Self::Stretch), // options.align ?? "stretch"
            Some("stretch") => Some(Self::Stretch),
            Some("start") => Some(Self::Start),
            Some("center") => Some(Self::Center),
            Some("end") => Some(Self::End),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum VisibleSpec {
    Always,
    Never,
    WidthAtLeast(f64),
    HeightAtLeast(f64),
    All(Vec<VisibleSpec>),
    Any(Vec<VisibleSpec>),
}

impl VisibleSpec {
    pub fn from_json(value: Option<&serde_json::Value>) -> Option<Self> {
        match value {
            None | Some(serde_json::Value::Null) => Some(Self::Always),
            Some(serde_json::Value::Object(obj)) => {
                let kind = obj.get("kind").and_then(serde_json::Value::as_str)?;
                let number = |key: &str| obj.get(key).and_then(serde_json::Value::as_f64);
                match kind {
                    "always" => Some(Self::Always),
                    "never" => Some(Self::Never),
                    "widthAtLeast" => number("value").map(Self::WidthAtLeast),
                    "heightAtLeast" => number("value").map(Self::HeightAtLeast),
                    "all" => {
                        let of = obj.get("of").and_then(serde_json::Value::as_array)?;
                        let mut specs = Vec::new();
                        for item in of {
                            specs.push(Self::from_json(Some(item))?);
                        }
                        Some(Self::All(specs))
                    }
                    "any" => {
                        let of = obj.get("of").and_then(serde_json::Value::as_array)?;
                        let mut specs = Vec::new();
                        for item in of {
                            specs.push(Self::from_json(Some(item))?);
                        }
                        Some(Self::Any(specs))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// `visible?.(viewport) ?? true`.
    pub fn eval(&self, viewport_width: f64, viewport_height: f64) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::WidthAtLeast(value) => viewport_width >= *value,
            Self::HeightAtLeast(value) => viewport_height >= *value,
            Self::All(of) => of.iter().all(|s| s.eval(viewport_width, viewport_height)),
            Self::Any(of) => of.iter().any(|s| s.eval(viewport_width, viewport_height)),
        }
    }
}

pub struct StackEntry {
    pub component: Box<dyn Component>,
    /// `basis?: number | "auto"` — None = auto/undefined.
    pub basis: Option<f64>,
    pub grow: Option<f64>,
    pub shrink: Option<f64>,
    pub min_size: Option<f64>,
    pub max_size: Option<f64>,
    pub visible: VisibleSpec,
}

pub trait StackEntryLike {
    fn entry_component(&mut self) -> &mut dyn Component;
    fn entry_basis(&self) -> Option<f64>;
    fn entry_grow(&self) -> Option<f64>;
    fn entry_shrink(&self) -> Option<f64>;
    fn entry_min_size(&self) -> Option<f64>;
    fn entry_max_size(&self) -> Option<f64>;
    fn entry_visible(&self, viewport_width: f64, viewport_height: f64) -> bool;
}

impl StackEntryLike for StackEntry {
    fn entry_component(&mut self) -> &mut dyn Component {
        self.component.as_mut()
    }
    fn entry_basis(&self) -> Option<f64> {
        self.basis
    }
    fn entry_grow(&self) -> Option<f64> {
        self.grow
    }
    fn entry_shrink(&self) -> Option<f64> {
        self.shrink
    }
    fn entry_min_size(&self) -> Option<f64> {
        self.min_size
    }
    fn entry_max_size(&self) -> Option<f64> {
        self.max_size
    }
    fn entry_visible(&self, w: f64, h: f64) -> bool {
        self.visible.eval(w, h)
    }
}

pub fn visible_stack_entries(entries: &[StackEntry], viewport_width: f64, viewport_height: f64) -> Vec<usize> {
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.visible.eval(viewport_width, viewport_height))
        .map(|(index, _)| index)
        .collect()
}

fn clamp_size<E: StackEntryLike + ?Sized>(size: f64, entry: &E) -> f64 {
    let min = entry.entry_min_size().unwrap_or(0.0).floor().max(0.0);
    let max = entry.entry_max_size().unwrap_or(MAX_SAFE_INTEGER).floor().max(min);
    min.max(max.min(size.floor().max(0.0)))
}

fn distribute<E: StackEntryLike>(sizes: &mut [f64], entries: &[&E], amount: f64, mode: &str) {
    let mut remaining = amount;
    while remaining > 0.0 {
        let candidates: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(index, entry)| {
                if mode == "grow" {
                    entry.entry_grow().unwrap_or(0.0) > 0.0
                        && sizes[*index] < entry.entry_max_size().unwrap_or(MAX_SAFE_INTEGER)
                } else {
                    entry.entry_shrink().unwrap_or(1.0) > 0.0
                        && sizes[*index] > entry.entry_min_size().unwrap_or(0.0)
                }
            })
            .map(|(index, _)| index)
            .collect();
        if candidates.is_empty() {
            return;
        }

        let total_weight = candidates
            .iter()
            .map(|&index| {
                let entry = entries[index];
                if mode == "grow" {
                    entry.entry_grow().unwrap_or(0.0)
                } else {
                    entry.entry_shrink().unwrap_or(1.0) * 1.0f64.max(sizes[index])
                }
            })
            .sum::<f64>();
        let mut distributed = 0.0;
        for &index in &candidates {
            if remaining <= 0.0 {
                break;
            }
            let entry = entries[index];
            let weight = if mode == "grow" {
                entry.entry_grow().unwrap_or(0.0)
            } else {
                entry.entry_shrink().unwrap_or(1.0) * 1.0f64.max(sizes[index])
            };
            let proposed = 1.0f64.max(((remaining * weight) / total_weight).floor());
            let capacity = if mode == "grow" {
                entry.entry_max_size().unwrap_or(MAX_SAFE_INTEGER) - sizes[index]
            } else {
                sizes[index] - entry.entry_min_size().unwrap_or(0.0)
            };
            let delta = remaining.min(proposed).min(capacity);
            if delta <= 0.0 {
                continue;
            }
            if mode == "grow" {
                sizes[index] += delta;
            } else {
                sizes[index] -= delta;
            }
            remaining -= delta;
            distributed += delta;
        }
        if distributed == 0.0 {
            return;
        }
    }
}

pub fn allocate_stack_sizes<E: StackEntryLike>(
    entries: &[&E],
    intrinsic_sizes: &[f64],
    available_size: Option<f64>,
    gap: f64,
) -> Vec<f64> {
    let mut sizes: Vec<f64> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let basis = match entry.entry_basis() {
                None => intrinsic_sizes.get(index).copied().unwrap_or(0.0),
                Some(basis) => basis,
            };
            clamp_size(basis, *entry)
        })
        .collect();
    let Some(available) = available_size else {
        return sizes;
    };

    let content_size = (available.floor() - 0f64.max(entries.len() as f64 - 1.0) * gap).max(0.0);
    let total: f64 = sizes.iter().sum();
    if total < content_size {
        distribute(&mut sizes, entries, content_size - total, "grow");
    } else if total > content_size {
        distribute(&mut sizes, entries, total - content_size, "shrink");
    }
    sizes
}

pub struct StackComponent {
    pub entries: Vec<StackEntry>,
    pub gap: f64,
    pub align: StackAlign,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spacer::Spacer;

    fn entry(basis: Option<f64>, grow: Option<f64>, shrink: Option<f64>, min: Option<f64>, max: Option<f64>) -> StackEntry {
        StackEntry {
            component: Box::new(Spacer::default()),
            basis,
            grow,
            shrink,
            min_size: min,
            max_size: max,
            visible: VisibleSpec::Always,
        }
    }

    #[test]
    fn allocate_no_available() {
        let entries = vec![entry(Some(3.0), None, None, None, None), entry(None, None, None, None, None)];
        assert_eq!(allocate_stack_sizes(&entries.iter().collect::<Vec<_>>(), &[5.0, 7.0], None, 0.0), [3.0, 7.0]);
    }

    #[test]
    fn grow_by_weight() {
        let entries = vec![entry(None, Some(1.0), None, None, None), entry(None, Some(3.0), None, None, None)];
        assert_eq!(allocate_stack_sizes(&entries.iter().collect::<Vec<_>>(), &[0.0, 0.0], Some(8.0), 0.0), [3.0, 5.0]);
    }

    #[test]
    fn shrink_respects_min() {
        let entries = vec![
            entry(None, None, Some(1.0), Some(2.0), None),
            entry(None, None, Some(1.0), Some(2.0), None),
        ];
        let out = allocate_stack_sizes(&entries.iter().collect::<Vec<_>>(), &[5.0, 5.0], Some(6.0), 0.0);
        assert_eq!(out, [2.0, 4.0]);
    }

    #[test]
    fn gap_reduces_content() {
        let entries = vec![entry(None, None, None, None, None), entry(None, None, None, None, None)];
        let out = allocate_stack_sizes(&entries.iter().collect::<Vec<_>>(), &[3.0, 3.0], Some(10.0), 2.0);
        assert_eq!(out, [3.0, 3.0]);
    }

    #[test]
    fn grow_respects_max() {
        let entries = vec![
            entry(None, Some(1.0), None, None, Some(2.0)),
            entry(None, Some(1.0), None, None, None),
        ];
        let out = allocate_stack_sizes(&entries.iter().collect::<Vec<_>>(), &[0.0, 0.0], Some(8.0), 0.0);
        assert_eq!(out[0], 2.0, "maxSize 2 clamped");
        assert_eq!(out[0] + out[1], 8.0);
    }
}
