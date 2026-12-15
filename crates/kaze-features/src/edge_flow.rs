//! Modo "Dois PCs, um fluxo": alternância automática de cursor na borda da tela.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EdgeSide {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeSwitchConfig {
    pub enabled: bool,
    pub side: EdgeSide,
    pub screen_w: u32,
    pub screen_h: u32,
    pub dwell_ms: u64,
}

impl Default for EdgeSwitchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            side: EdgeSide::Right,
            screen_w: 1920,
            screen_h: 1080,
            dwell_ms: 120,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowTarget {
    LocalPc,
    RemotePc,
}

pub struct EdgeSwitchStateMachine {
    cfg: EdgeSwitchConfig,
    target: FlowTarget,
    edge_entered_ms: Option<u64>,
    last_switch_ms: u64,
}

impl EdgeSwitchStateMachine {
    pub fn new(cfg: EdgeSwitchConfig) -> Self {
        Self {
            cfg,
            target: FlowTarget::LocalPc,
            edge_entered_ms: None,
            last_switch_ms: 0,
        }
    }

    pub fn current_target(&self) -> FlowTarget {
        self.target
    }

    pub fn update_config(&mut self, cfg: EdgeSwitchConfig) {
        self.cfg = cfg;
    }

    /// Atualiza posição do cursor e retorna `Some(new_target)` quando houver troca de PC.
    pub fn on_cursor(&mut self, x: i32, y: i32, now_ms: u64) -> Option<FlowTarget> {
        if !self.cfg.enabled || now_ms.saturating_sub(self.last_switch_ms) < 250 {
            return None;
        }
        let max_x = self.cfg.screen_w.saturating_sub(2) as i32;
        let max_y = self.cfg.screen_h.saturating_sub(2) as i32;

        let want_edge = match self.target {
            FlowTarget::LocalPc => self.cfg.side,
            FlowTarget::RemotePc => match self.cfg.side {
                EdgeSide::Right => EdgeSide::Left,
                EdgeSide::Left => EdgeSide::Right,
                EdgeSide::Bottom => EdgeSide::Top,
                EdgeSide::Top => EdgeSide::Bottom,
            },
        };

        let at_edge = match want_edge {
            EdgeSide::Left => x <= 1,
            EdgeSide::Right => x >= max_x,
            EdgeSide::Top => y <= 1,
            EdgeSide::Bottom => y >= max_y,
        };

        if !at_edge {
            self.edge_entered_ms = None;
            return None;
        }

        let start = *self.edge_entered_ms.get_or_insert(now_ms);
        if now_ms.saturating_sub(start) >= self.cfg.dwell_ms {
            self.edge_entered_ms = None;
            self.last_switch_ms = now_ms;
            self.target = match self.target {
                FlowTarget::LocalPc => FlowTarget::RemotePc,
                FlowTarget::RemotePc => FlowTarget::LocalPc,
            };
            return Some(self.target);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_flow_switches_between_local_and_remote() {
        let mut sm = EdgeSwitchStateMachine::new(EdgeSwitchConfig {
            enabled: true,
            side: EdgeSide::Right,
            screen_w: 1920,
            screen_h: 1080,
            dwell_ms: 100,
        });
        assert_eq!(sm.current_target(), FlowTarget::LocalPc);
        assert_eq!(sm.on_cursor(1919, 500, 1000), None);
        assert_eq!(sm.on_cursor(1919, 500, 1110), Some(FlowTarget::RemotePc));

        // Borda oposta (Left) retorna para o PC local
        assert_eq!(sm.on_cursor(0, 500, 1500), None);
        assert_eq!(sm.on_cursor(0, 500, 1620), Some(FlowTarget::LocalPc));
    }
}
