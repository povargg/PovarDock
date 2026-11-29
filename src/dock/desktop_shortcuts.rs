//! The configured desktop chord and its Shift variant share the same dispatch rules.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey,
};

pub const COUNT: usize = 9;
const FIRST: usize = 101;
const MODIFIER_MASK: u32 = 0xf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Switch,
    MoveWindow,
}

impl Action {
    fn modifiers(self, base: u32) -> u32 {
        match self {
            Self::Switch => base,
            Self::MoveWindow => base | MOD_SHIFT.0,
        }
    }

    pub fn for_modifiers(base: u32, held: u32) -> Option<Self> {
        if base == 0 {
            return None;
        }
        [Self::Switch, Self::MoveWindow]
            .into_iter()
            .find(|action| action.modifiers(base) == held)
    }

    pub fn id(self, index: usize) -> usize {
        match self {
            Self::Switch => FIRST + index,
            Self::MoveWindow => FIRST + COUNT + index,
        }
    }
}

pub fn is_desktop_hotkey(id: usize) -> bool {
    (FIRST..FIRST + 2 * COUNT).contains(&id)
}

#[derive(Default)]
pub struct Shortcuts {
    modifiers: u32,
    move_registered: bool,
}

pub struct Unavailable {
    pub action: Action,
    pub digit: usize,
}

impl Shortcuts {
    pub fn win_modifiers(&self) -> u32 {
        if self.modifiers & MOD_WIN.0 != 0 {
            self.modifiers
        } else {
            0
        }
    }

    pub fn decode(&self, id: usize, chord: u32) -> Option<(Action, usize)> {
        let action = Action::for_modifiers(self.modifiers, chord & MODIFIER_MASK)?;
        if action == Action::MoveWindow && self.win_modifiers() == 0 && !self.move_registered {
            return None;
        }
        let index = id.checked_sub(action.id(0)).filter(|&index| index < COUNT)?;
        let expected = u32::from(b'1') + index as u32;
        (chord >> 16 == expected).then_some((action, index))
    }

    pub fn configure(&mut self, owner: HWND, wanted: u32) -> Result<(), Unavailable> {
        if wanted != self.modifiers {
            let old = self.modifiers;
            self.unregister(owner);
            if let Err(error) = register_bank(owner, Action::Switch, wanted) {
                if register_bank(owner, Action::Switch, old).is_ok() {
                    self.modifiers = old;
                    let _ = self.register_move(owner);
                }
                return Err(error);
            }
            self.modifiers = wanted;
        }
        self.register_move(owner)
    }

    fn register_move(&mut self, owner: HWND) -> Result<(), Unavailable> {
        if self.modifiers != 0 && self.win_modifiers() == 0 && !self.move_registered {
            register_bank(owner, Action::MoveWindow, self.modifiers)?;
            self.move_registered = true;
        }
        Ok(())
    }

    pub fn unregister(&mut self, owner: HWND) {
        if self.modifiers != 0 && self.win_modifiers() == 0 {
            unregister_bank(owner, Action::Switch, COUNT);
        }
        if self.move_registered {
            unregister_bank(owner, Action::MoveWindow, COUNT);
        }
        *self = Self::default();
    }
}

fn register_bank(owner: HWND, action: Action, base: u32) -> Result<(), Unavailable> {
    if base == 0 || base & MOD_WIN.0 != 0 {
        return Ok(());
    }
    let modifiers = HOT_KEY_MODIFIERS(action.modifiers(base)) | MOD_NOREPEAT;
    for index in 0..COUNT {
        let key = u32::from(b'1') + index as u32;
        if unsafe { RegisterHotKey(Some(owner), action.id(index) as i32, modifiers, key) }.is_err() {
            unregister_bank(owner, action, index);
            return Err(Unavailable {
                action,
                digit: index + 1,
            });
        }
    }
    Ok(())
}

fn unregister_bank(owner: HWND, action: Action, count: usize) {
    for index in 0..count {
        let _ = unsafe { UnregisterHotKey(Some(owner), action.id(index) as i32) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_dispatches_to_the_move_bank_for_each_modifier_selection() {
        for base in [1, 2, 3, 8, 9, 10, 11] {
            let keys = Shortcuts {
                modifiers: base,
                move_registered: true,
            };
            for index in 0..COUNT {
                let vk = (u32::from(b'1') + index as u32) << 16;
                for action in [Action::Switch, Action::MoveWindow] {
                    let chord = action.modifiers(base) | vk;
                    assert_eq!(keys.decode(action.id(index), chord), Some((action, index)));
                    assert_eq!(keys.decode(action.id(index), chord ^ MOD_SHIFT.0), None);
                    assert_eq!(keys.decode(action.id(index), chord ^ (1 << 16)), None);
                }
            }
        }
        assert_eq!(Action::for_modifiers(0, MOD_SHIFT.0), None);
    }

    #[test]
    fn unavailable_move_bank_leaves_switching_enabled_and_queued_moves_ignored() {
        let keys = Shortcuts {
            modifiers: 1,
            move_registered: false,
        };
        let digit = u32::from(b'1') << 16;
        assert_eq!(keys.decode(Action::Switch.id(0), digit | 1), Some((Action::Switch, 0)));
        assert_eq!(keys.decode(Action::MoveWindow.id(0), digit | 1 | MOD_SHIFT.0), None);
    }
}
