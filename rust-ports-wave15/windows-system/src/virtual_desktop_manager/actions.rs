//! What can be done with desktops and windows, in terms of a few calls of `system::Desktops`.
use super::system::Desktops;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pin {
    Toggle,
    On,
    Off,
    Check,
}

/// Desktops are counted from 1, as people do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Go(u32),
    Next,
    Previous,
    /// Moves the active window and goes with it.
    Follow(u32),
    FollowNext,
    FollowPrevious,
    /// Moves the active window and stays.
    Stay(u32),
    Create,
    CreateStay,
    Remove,
    Ensure(u32),
    Window(Pin),
    App(Pin),
    Current,
    Count,
}

impl Act {
    pub fn of_command(command: &str) -> Option<Self> {
        let numbered = |prefix: &str| command.strip_prefix(prefix)?.parse::<u32>().ok().filter(|n| (1..=5).contains(n));
        if let Some(n) = numbered("go-to-desktop-") {
            return Some(Self::Go(n));
        }
        if let Some(n) = numbered("move-to-desktop-") {
            return Some(Self::Follow(n));
        }
        if let Some(n) = numbered("move-window-stay-") {
            return Some(Self::Stay(n));
        }
        Some(match command {
            "go-to-next-desktop" => Self::Next,
            "go-to-previous-desktop" => Self::Previous,
            "move-window-next-desktop" => Self::FollowNext,
            "move-window-previous-desktop" => Self::FollowPrevious,
            "create-desktop" => Self::Create,
            "create-desktop-stay" => Self::CreateStay,
            "remove-desktop" => Self::Remove,
            "ensure-desktops" => Self::Ensure(5),
            "pin-window" => Self::Window(Pin::Toggle),
            "explicit-pin-window" => Self::Window(Pin::On),
            "explicit-unpin-window" => Self::Window(Pin::Off),
            "check-window-pinned" => Self::Window(Pin::Check),
            "pin-app" => Self::App(Pin::Toggle),
            "explicit-pin-app" => Self::App(Pin::On),
            "explicit-unpin-app" => Self::App(Pin::Off),
            "check-app-pinned" => Self::App(Pin::Check),
            "get-current-desktop" => Self::Current,
            "get-desktop-count" => Self::Count,
            _ => return None,
        })
    }
}

/// The neighbour, going round at the ends.
fn beside(current: u32, count: u32, forward: bool) -> u32 {
    let count = count.max(1);
    if forward {
        current % count + 1
    } else {
        (current + count - 2) % count + 1
    }
}

fn ensure(desktops: &Desktops, wanted: u32) -> Result<u32, String> {
    let count = desktops.count()?;
    for _ in count..wanted {
        desktops.create()?;
    }
    Ok(wanted.saturating_sub(count))
}

fn go(desktops: &Desktops, number: u32) -> Result<String, String> {
    if desktops.current()? != number {
        desktops.switch(number)?;
    }
    Ok(format!("Desktop {number}"))
}

fn follow(desktops: &Desktops, number: u32) -> Result<String, String> {
    // The window has to be known before anything changes, or a new desktop would be left behind.
    let window = desktops.active_window()?;
    ensure(desktops, number)?;
    desktops.move_window(&window, number)?;
    go(desktops, number)?;
    desktops.focus(&window);
    Ok(format!("Moved the window to desktop {number}"))
}

fn pin(desktops: &Desktops, app: bool, wish: Pin) -> Result<String, String> {
    let window = desktops.active_window()?;
    let what = if app { "app" } else { "window" };
    let before = desktops.pinned(&window, app)?;
    let after = match wish {
        Pin::Toggle => !before,
        Pin::On => true,
        Pin::Off => false,
        Pin::Check => {
            return Ok(match before {
                true => format!("This {what} is pinned to all desktops"),
                false => format!("This {what} is not pinned"),
            })
        }
    };
    if after != before {
        desktops.set_pinned(&window, app, after)?;
    }
    Ok(match after {
        true => format!("Pinned the {what} to all desktops"),
        false => format!("Unpinned the {what}"),
    })
}

pub fn perform(act: Act) -> Result<String, String> {
    let desktops = Desktops::open()?;
    match act {
        Act::Go(number) => {
            ensure(&desktops, number)?;
            go(&desktops, number)
        }
        Act::Next | Act::Previous => go(&desktops, beside(desktops.current()?, desktops.count()?, act == Act::Next)),
        Act::Follow(number) => follow(&desktops, number),
        Act::FollowNext | Act::FollowPrevious => {
            follow(&desktops, beside(desktops.current()?, desktops.count()?, act == Act::FollowNext))
        }
        Act::Stay(number) => {
            let window = desktops.active_window()?;
            ensure(&desktops, number)?;
            desktops.move_window(&window, number)?;
            Ok(format!("Moved the window to desktop {number}"))
        }
        Act::Create => {
            desktops.create()?;
            let last = desktops.count()?;
            go(&desktops, last)?;
            Ok(format!("Created desktop {last}"))
        }
        Act::CreateStay => {
            desktops.create()?;
            Ok(format!("Created desktop {}", desktops.count()?))
        }
        Act::Remove => {
            if desktops.count()? < 2 {
                return Err("The last desktop cannot be removed".into());
            }
            let number = desktops.current()?;
            desktops.remove_current()?;
            Ok(format!("Removed desktop {number}"))
        }
        Act::Ensure(wanted) => Ok(match ensure(&desktops, wanted)? {
            0 => format!("There are already {} desktops", desktops.count()?),
            1 => format!("Created 1 desktop, now {wanted}"),
            added => format!("Created {added} desktops, now {wanted}"),
        }),
        Act::Window(wish) => pin(&desktops, false, wish),
        Act::App(wish) => pin(&desktops, true, wish),
        Act::Current => Ok(format!("Desktop {} of {}", desktops.current()?, desktops.count()?)),
        Act::Count => Ok(match desktops.count()? {
            1 => "1 desktop".into(),
            count => format!("{count} desktops"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neighbours_go_round() {
        assert_eq!([beside(1, 3, true), beside(3, 3, true), beside(1, 3, false), beside(3, 3, false)], [2, 1, 3, 2]);
        assert_eq!([beside(1, 1, true), beside(1, 1, false)], [1, 1]);
    }

    #[test]
    fn commands_map_to_actions() {
        assert_eq!(Act::of_command("go-to-desktop-5"), Some(Act::Go(5)));
        assert_eq!(Act::of_command("move-window-stay-3"), Some(Act::Stay(3)));
        assert_eq!(Act::of_command("go-to-desktop-9"), None);
        assert_eq!(Act::of_command("view-shortcuts"), None);
    }
}
