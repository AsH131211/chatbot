use crate::tools::Action;
use std::{
    io::Read,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Permissions {
    pending: Option<(u64, Instant, Action)>,
}

impl Permissions {
    pub fn propose(&mut self, action: Action) -> crate::Result<(u64, String)> {
        let mut entropy = [0; 8];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut entropy)?;
        let id = u64::from_ne_bytes(entropy) & ((1 << 52) - 1);
        let description = match &action {
            Action::WatchWindow(target) => format!(
                "Stream the screen area occupied by {} to the local vision model until stopped? Overlays may also be visible. Press Esc to stop.",
                target["class"]
            ),
            Action::Browser(task) => task.preview(),
            Action::Desktop { step, identity } => step.preview(identity),
            Action::Clipboard => "Read the text clipboard and display it in JARVIS?".into(),
            Action::Copy { text } => format!("Replace your clipboard with {text:?}?"),
            Action::Open { desktop_id } => format!("Launch {desktop_id:?}."),
            Action::SetVolume { percent } => format!("Set volume to {percent}%."),
            Action::Switch { workspace } => format!("Switch to workspace {workspace}."),
            _ => action
                .terminal_preview()
                .unwrap_or_else(|| format!("{action:#?}")),
        };
        self.pending = Some((id, Instant::now(), action));
        Ok((id, description))
    }

    pub fn clear(&mut self) {
        self.pending = None;
    }

    pub fn confirm(&mut self, id: u64) -> crate::Result<Action> {
        if self
            .pending
            .as_ref()
            .is_some_and(|(pending, timestamp, _)| {
                *pending == id && timestamp.elapsed() < Duration::from_secs(90)
            })
        {
            return Ok(self.pending.take().unwrap().2);
        }
        Err("Confirmation is invalid or expired".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_confirmation_can_be_consumed() -> crate::Result<()> {
        let mut permissions = Permissions::default();
        let (first, _) = permissions.propose(Action::SetVolume { percent: 10 })?;
        let (current, _) = permissions.propose(Action::SetVolume { percent: 30 })?;

        assert!(permissions.confirm(first).is_err());
        assert!(matches!(
            permissions.confirm(current)?,
            Action::SetVolume { percent: 30 }
        ));
        assert!(permissions.confirm(current).is_err());
        Ok(())
    }

    #[test]
    fn expired_confirmation_is_rejected() {
        let mut permissions = Permissions {
            pending: Some((
                17,
                Instant::now() - Duration::from_secs(91),
                Action::Clipboard,
            )),
        };
        assert!(permissions.confirm(17).is_err());
    }
}
