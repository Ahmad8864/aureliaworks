# Events for launchers

Valve's client draws an overlay over the game. Aurelia does not, but a launcher can: while it runs `aurelia overlay <APPID>`, it receives what the game wanted to show and sends back what the user did. Without a launcher the game behaves as before: web, store and profile pages open in a browser, `IsOverlayEnabled` is false, and text input is refused so the game uses its own.

The command needs the session daemon. It reads commands from stdin and writes events to stdout, one JSON object per line, and ends when stdin closes. Several launchers may watch the same game; each gets every event. `aurelia capabilities` lists the feature as `overlay.events`.

## Events

Every object has an `event` field. 64-bit IDs are strings, because JavaScript numbers cannot hold them. Ignore events and fields you do not know.

| `event` | Fields |
| --- | --- |
| `ready` | `app_id`; the first line |
| `overlay` | `dialog`, and where they apply `url`, `user`, `app_id`, `lobby`, `connect` |
| `text_input` | `password`, `multiline`, `description`, `max_length` (characters), `text` (what is there already) |
| `keyboard` | `mode`, and the text field's `x`, `y`, `width`, `height` in the game window |
| `input_dismissed` | `input`: `text_input` or `keyboard`; the game wants it closed |
| `achievement` | `name`, `title`; sent once the unlock is stored |
| `timeline` | `action`, see below |
| `purchase` | `order_id`, `url` of Steam's checkout page |
| `error` | `message`; a command that failed |
| `closed` | `app_id`; the last line |

`dialog` is `web`, `store`, `invite`, or the name the game passed to Steam (`friends`, `achievements`, `steamid`, `chat`, …). `keyboard`'s `mode` is Steam's `EFloatingGamepadTextInputMode`: 0 single line, 1 multiple lines, 2 email, 3 numeric.

When a launcher receives an `overlay` or `purchase` event, nothing opens a browser; the launcher has to show the URL. A purchase still needs `aurelia microtxn approve <order>` or `deny`.

## Commands

Every object has a `command` field.

| `command` | Fields | Effect in the game |
| --- | --- | --- |
| `capable` | `overlay` (bool) | `IsOverlayEnabled` answers this |
| `shown`, `hidden` | | `GameOverlayActivated_t`; send both, since games pause in between |
| `text_input` | `submitted` (bool), `text` | `GamepadTextInputDismissed_t`; longer text is cut to `max_length` |
| `keyboard_closed` | | `FloatingGamepadTextInputDismissed_t` |
| `invite` | `friend`, `lobby` (strings or numbers) | Invites the friend to the lobby on Steam |

If a launcher that was `capable` goes away, the game is told that the overlay is hidden and disabled.

```text
< {"event":"ready","app_id":480}
> {"command":"capable","overlay":true}
< {"event":"overlay","dialog":"store","app_id":480,"url":"https://store.steampowered.com/app/480"}
> {"command":"shown"}
> {"command":"hidden"}
```

## Timeline

`ISteamTimeline` marks moments for Steam's game recording. Nothing is recorded here; the marks are passed on. Times are in seconds relative to now, so `-5` means five seconds ago.

| `action` | Fields |
| --- | --- |
| `event` | `handle`, `title`, `description`, `icon`, `priority`, `clip`, `start`, `duration` |
| `start_event` | as `event`, without `duration` |
| `update_event` | `handle`, `title`, `description`, `icon`, `priority`, `clip` |
| `end_event` | `handle`, `end` |
| `remove_event`, `open_event` | `handle` |
| `tooltip` | `description`, `offset` |
| `clear_tooltip` | `offset` |
| `game_mode` | `mode` (Steam's `ETimelineGameMode`) |
| `start_phase`, `end_phase` | |
| `phase_id`, `open_phase` | `phase` |
| `phase_tag` | `name`, `icon`, `group`, `priority` |
| `phase_attribute` | `group`, `value`, `priority` |
