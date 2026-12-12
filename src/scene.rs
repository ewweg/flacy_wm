//! World coordinates stay in f64. Only the visible projection reaches Smithay's i32 space.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Camera {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            zoom: 1.0,
        }
    }
}

impl Camera {
    pub fn screen(&self, p: [f64; 2]) -> [f64; 2] {
        [(p[0] - self.x) * self.zoom, (p[1] - self.y) * self.zoom]
    }
    pub fn world(&self, p: [f64; 2]) -> [f64; 2] {
        [p[0] / self.zoom + self.x, p[1] / self.zoom + self.y]
    }
    pub fn zoom_at(&mut self, zoom: f64, anchor: [f64; 2]) {
        let world = self.world(anchor);
        self.zoom = zoom;
        self.x = world[0] - anchor[0] / zoom;
        self.y = world[1] - anchor[1] / zoom;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    Right,
    Up,
    Down,
}

impl Side {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "left" => Ok(Self::Left),
            "right" => Ok(Self::Right),
            "up" | "top" => Ok(Self::Up),
            "down" | "bottom" => Ok(Self::Down),
            _ => bail!("expected left, right, up or down"),
        }
    }
    pub fn delta(self) -> [f64; 2] {
        match self {
            Self::Left => [-1.0, 0.0],
            Self::Right => [1.0, 0.0],
            Self::Up => [0.0, -1.0],
            Self::Down => [0.0, 1.0],
        }
    }
    pub fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Up => Self::Down,
            Self::Down => Self::Up,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Node {
    pub id: u64,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Node {
    pub fn center(&self) -> [f64; 2] {
        [self.x + self.width / 2.0, self.y + self.height / 2.0]
    }
    fn beside(&self, other: &Self, side: Side, gap: f64) -> [f64; 2] {
        match side {
            Side::Left => [other.x - self.width - gap, other.y],
            Side::Right => [other.x + other.width + gap, other.y],
            Side::Up => [other.x, other.y - self.height - gap],
            Side::Down => [other.x, other.y + other.height + gap],
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Link {
    pub window: u64,
    pub anchor: u64,
    pub side: Side,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Scene {
    pub camera: Camera,
    pub windows: BTreeMap<u64, Node>,
    pub links: Vec<Link>,
    pub bookmarks: BTreeMap<String, Camera>,
    #[serde(skip)]
    next_id: u64,
}

impl Scene {
    pub fn add(&mut self, pos: [f64; 2], size: [f64; 2]) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.windows.insert(
            id,
            Node {
                id,
                x: pos[0],
                y: pos[1],
                width: size[0],
                height: size[1],
            },
        );
        id
    }

    pub fn remove(&mut self, id: u64) {
        self.detach(id);
        self.windows.remove(&id);
    }

    pub fn component(&self, id: u64) -> BTreeSet<u64> {
        if !self.windows.contains_key(&id) {
            return BTreeSet::new();
        }
        let mut found = BTreeSet::from([id]);
        let mut pending = vec![id];
        while let Some(id) = pending.pop() {
            for link in &self.links {
                let next = if link.window == id {
                    link.anchor
                } else if link.anchor == id {
                    link.window
                } else {
                    continue;
                };
                if found.insert(next) {
                    pending.push(next);
                }
            }
        }
        found
    }

    pub fn move_group(&mut self, id: u64, delta: [f64; 2]) -> bool {
        if !delta.into_iter().all(f64::is_finite) {
            return false;
        }
        let members = self.component(id);
        if members.is_empty()
            || !members.iter().all(|member| {
                self.windows.get(member).is_some_and(|window| {
                    (window.x + delta[0]).is_finite() && (window.y + delta[1]).is_finite()
                })
            })
        {
            return false;
        }
        for member in members {
            let window = self.windows.get_mut(&member).unwrap();
            window.x += delta[0];
            window.y += delta[1];
        }
        true
    }

    pub fn attach(&mut self, id: u64, target: u64, side: Side, gap: f64) -> Result<()> {
        ensure!(gap.is_finite() && gap >= 0.0, "invalid window gap");
        ensure!(
            !self.component(id).contains(&target),
            "windows already belong to the same group"
        );
        let window = self
            .windows
            .get(&id)
            .ok_or_else(|| anyhow::anyhow!("unknown window {id}"))?;
        let target_window = self
            .windows
            .get(&target)
            .ok_or_else(|| anyhow::anyhow!("unknown window {target}"))?;
        let pos = window.beside(target_window, side, gap);
        let delta = [pos[0] - window.x, pos[1] - window.y];
        ensure!(self.move_group(id, delta), "window coordinate overflow");
        self.links.push(Link {
            window: id,
            anchor: target,
            side,
        });
        Ok(())
    }

    pub fn detach(&mut self, id: u64) {
        self.links.retain(|l| l.window != id && l.anchor != id);
    }

    pub fn reflow(&mut self, root: u64, gap: f64) -> bool {
        if !gap.is_finite() || gap < 0.0 {
            return false;
        }
        let Some(root_window) = self.windows.get(&root) else {
            return false;
        };
        if !root_window.x.is_finite() || !root_window.y.is_finite() {
            return false;
        }
        let mut positions = BTreeMap::from([(root, [root_window.x, root_window.y])]);
        let mut pending = vec![root];
        while let Some(id) = pending.pop() {
            let anchor = Node {
                x: positions[&id][0],
                y: positions[&id][1],
                ..self.windows[&id].clone()
            };
            for link in &self.links {
                let (next, side) = if link.anchor == id {
                    (link.window, link.side)
                } else if link.window == id {
                    (link.anchor, link.side.opposite())
                } else {
                    continue;
                };
                if positions.contains_key(&next) {
                    continue;
                }
                let Some(window) = self.windows.get(&next) else {
                    return false;
                };
                let pos = window.beside(&anchor, side, gap);
                if !pos.into_iter().all(f64::is_finite) {
                    return false;
                }
                positions.insert(next, pos);
                pending.push(next);
            }
        }
        for (id, pos) in positions {
            let window = self.windows.get_mut(&id).unwrap();
            window.x = pos[0];
            window.y = pos[1];
        }
        true
    }

    pub fn neighbor(&self, id: u64, side: Side, outside_group: bool) -> Option<u64> {
        let center = self.windows.get(&id)?.center();
        // A common scale preserves ranking while keeping even differences
        // between opposite finite coordinates within the range of f64.
        let scale = if self.windows.values().any(|window| {
            window
                .center()
                .into_iter()
                .any(|coordinate| coordinate.abs() > f64::MAX / 4.0)
        }) {
            0.25
        } else {
            1.0
        };
        let group = if outside_group {
            self.component(id)
        } else {
            BTreeSet::from([id])
        };
        self.windows
            .values()
            .filter(|w| !group.contains(&w.id))
            .filter_map(|w| {
                let other = w.center();
                let dx = other[0] * scale - center[0] * scale;
                let dy = other[1] * scale - center[1] * scale;
                let (along, across) = match side {
                    Side::Left => (-dx, dy),
                    Side::Right => (dx, dy),
                    Side::Up => (-dy, dx),
                    Side::Down => (dy, dx),
                };
                (along > 0.0).then_some((w.id, (along * 0.5).hypot(across)))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)))
            .map(|v| v.0)
    }

    pub fn snap(&mut self, id: u64, gap: f64, threshold: f64) -> Result<bool> {
        ensure!(self.windows.contains_key(&id), "unknown window {id}");
        let group = self.component(id);
        let mut best: Option<(f64, u64, u64, Side)> = None;
        for member in &group {
            let a = &self.windows[member];
            for b in self.windows.values().filter(|w| !group.contains(&w.id)) {
                for side in [Side::Left, Side::Right, Side::Up, Side::Down] {
                    let target = a.beside(b, side, gap);
                    let distance = (a.x - target[0]).hypot(a.y - target[1]);
                    if distance <= threshold && best.as_ref().is_none_or(|v| distance < v.0) {
                        best = Some((distance, a.id, b.id, side));
                    }
                }
            }
        }
        if let Some((_, member, target, side)) = best {
            self.attach(member, target, side, gap)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn ribbon(&self, id: u64, forward: bool) -> Option<u64> {
        let mut members = self.component(id).into_iter().collect::<Vec<_>>();
        members.sort_by(|a, b| {
            self.windows[a]
                .x
                .total_cmp(&self.windows[b].x)
                .then_with(|| self.windows[a].y.total_cmp(&self.windows[b].y))
                .then(a.cmp(b))
        });
        let index = members.iter().position(|v| *v == id)?;
        let step = if forward { 1 } else { members.len() - 1 };
        Some(members[(index + step) % members.len()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_preserves_pointer_and_roundtrips_far_coordinates() {
        let mut camera = Camera {
            x: 1e12,
            y: -1e12,
            zoom: 0.25,
        };
        let point = [531.0, 318.0];
        let before = camera.world(point);
        camera.zoom_at(2.0, point);
        assert_eq!(before, camera.world(point));
        assert_eq!(camera.screen(camera.world(point)), point);
    }

    #[test]
    fn groups_join_move_resize_and_split() {
        let mut scene = Scene::default();
        let a = scene.add([0.0, 0.0], [100.0, 80.0]);
        let b = scene.add([400.0, 0.0], [200.0, 80.0]);
        let c = scene.add([0.0, 500.0], [100.0, 80.0]);
        scene.attach(b, a, Side::Right, 8.0).unwrap();
        scene.attach(c, b, Side::Down, 8.0).unwrap();
        assert!(scene.attach(a, c, Side::Left, 8.0).is_err());
        scene.move_group(c, [-500.0, 200.0]);
        assert_eq!(scene.windows[&a].x, -500.0);
        assert_eq!(scene.windows[&c].y, 288.0);
        scene.windows.get_mut(&a).unwrap().width = 150.0;
        scene.reflow(a, 8.0);
        assert_eq!(scene.windows[&b].x, -342.0);
        scene.detach(b);
        assert_eq!(scene.component(a).len(), 1);
        assert_eq!(scene.component(c).len(), 1);
    }

    #[test]
    fn removing_dragged_window_invalidates_group_operations() {
        let mut scene = Scene::default();
        let a = scene.add([0.0, 0.0], [100.0, 80.0]);
        let b = scene.add([400.0, 0.0], [100.0, 80.0]);
        scene.attach(b, a, Side::Right, 8.0).unwrap();

        // A client can close while its compositor drag still owns a stale ID.
        scene.remove(a);
        assert!(scene.component(a).is_empty());
        assert!(scene.snap(a, 8.0, 24.0).is_err());
        assert_eq!(scene.ribbon(a, true), None);
        assert_eq!(scene.ribbon(a, false), None);
        scene.move_group(a, [200.0, 200.0]);
        assert_eq!(scene.windows[&b].x, 108.0);
        assert_eq!(scene.windows[&b].y, 0.0);
        assert_eq!(scene.component(b), BTreeSet::from([b]));
    }

    #[test]
    fn overflowing_group_moves_and_attachments_leave_the_scene_unchanged() {
        let mut scene = Scene::default();
        let a = scene.add([0.0, 0.0], [100.0, 80.0]);
        let b = scene.add([1e308, 0.0], [100.0, 80.0]);
        let target = scene.add([1e308, 100.0], [100.0, 80.0]);
        scene.attach(b, a, Side::Right, 1e308).unwrap();
        let before = serde_json::to_value(&scene).unwrap();

        // The first member's new coordinate fits, but the second's does not.
        assert!(!scene.move_group(a, [1e308, 0.0]));
        assert_eq!(serde_json::to_value(&scene).unwrap(), before);
        assert!(scene.attach(a, target, Side::Right, 0.0).is_err());
        assert_eq!(serde_json::to_value(&scene).unwrap(), before);
        assert!(!scene.move_group(a, [f64::NAN, 0.0]));
        assert!(scene.attach(a, target, Side::Right, f64::INFINITY).is_err());
        assert!(scene.attach(a, target, Side::Right, -1.0).is_err());
        assert_eq!(serde_json::to_value(&scene).unwrap(), before);

        let mut separate = Scene::default();
        let left = separate.add([-1e308, 0.0], [100.0, 80.0]);
        let right = separate.add([1e308, 0.0], [100.0, 80.0]);
        let before = serde_json::to_value(&separate).unwrap();
        // Both endpoints fit, but the translation between them does not.
        assert!(separate.attach(left, right, Side::Right, 8.0).is_err());
        assert_eq!(serde_json::to_value(&separate).unwrap(), before);
    }

    #[test]
    fn overflowing_reflow_is_atomic_and_can_be_retried() {
        let mut scene = Scene::default();
        let a = scene.add([0.0, 0.0], [100.0, 80.0]);
        let b = scene.add([400.0, 0.0], [100.0, 80.0]);
        let c = scene.add([800.0, 0.0], [100.0, 80.0]);
        scene.attach(b, a, Side::Right, 8.0).unwrap();
        scene.attach(c, b, Side::Right, 8.0).unwrap();
        let before = serde_json::to_value(&scene).unwrap();

        // The first edge is representable; the second would overflow.
        assert!(!scene.reflow(a, 1e308));
        assert_eq!(serde_json::to_value(&scene).unwrap(), before);
        assert!(!scene.reflow(a, f64::NAN));
        assert_eq!(serde_json::to_value(&scene).unwrap(), before);
        assert!(scene.reflow(a, 20.0));
        assert_eq!(scene.windows[&b].x, 120.0);
        assert_eq!(scene.windows[&c].x, 240.0);
    }

    #[test]
    fn directional_navigation_orders_far_finite_distances() {
        for magnitude in [1e200, 1e308] {
            for side in [Side::Left, Side::Right, Side::Up, Side::Down] {
                let mut scene = Scene::default();
                let [dx, dy] = side.delta();
                let source = scene.add([-dx * magnitude, -dy * magnitude], [100.0, 80.0]);
                let farther = scene.add([dx * magnitude, dy * magnitude], [100.0, 80.0]);
                let nearer = scene.add([0.0, 0.0], [100.0, 80.0]);
                assert_eq!(scene.neighbor(source, side, false), Some(nearer));
                scene.remove(nearer);
                assert_eq!(scene.neighbor(source, side, false), Some(farther));
            }
        }
    }

    #[test]
    fn snaps_all_four_sides_and_rejects_distant_windows() {
        for side in [Side::Left, Side::Right, Side::Up, Side::Down] {
            let mut scene = Scene::default();
            let a = scene.add([0.0, 0.0], [100.0, 80.0]);
            let b = scene.add([1000.0, 1000.0], [100.0, 80.0]);
            assert!(!scene.snap(b, 8.0, 24.0).unwrap());
            let p = scene.windows[&b].beside(&scene.windows[&a], side, 8.0);
            let w = scene.windows.get_mut(&b).unwrap();
            w.x = p[0] + 2.0;
            w.y = p[1] + 2.0;
            assert!(scene.snap(b, 8.0, 24.0).unwrap());
            assert_eq!(scene.links[0].side, side);
        }
    }
}
