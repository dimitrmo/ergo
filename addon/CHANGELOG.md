# Changelog

## 0.0.50

### Changed

- Measure test coverage in CI and show it in the README
- Don't lose edits in the editor, and show failures instead of hiding them
- Keep ergo running through crashing steps, hostile data and odd settings

## 0.0.49

### Changed

- Adapt the editor to React Flow 13
- Bump @xyflow/react from 12.12.1 to 13.1.0 in /frontend

## 0.0.48

### Changed

- Keep ring after rustls deprecated its provider
- Bump the cargo-minor-patch group across 1 directory with 10 updates

## 0.0.47

### Changed

- Bump croner from 4.0.2 to 5.1.0 in /backend

## 0.0.46

### Changed

- Bump the npm-minor-patch group across 1 directory with 4 updates

## 0.0.45

### Changed

- Bump taiki-e/install-action

## 0.0.44

### Changed

- Bump rusqlite from 0.41.1 to 0.43.0 in /backend

## 0.0.43

### Changed

- Bump the npm-minor-patch group across 1 directory with 8 updates

## 0.0.42

### Changed

- Bump the actions group with 2 updates

## 0.0.41

### Changed

- Replace an unusable web push key instead of crashing at start

## 0.0.40

### Changed

- Drop the AppArmor profile from this change (ERGO-SEC-008)
- Run ergo as its own user; add an AppArmor profile (ERGO-SEC-008)

## 0.0.39

### Changed

- Read-only CI token by default, actions pinned to SHAs (ERGO-SEC-007)

## 0.0.38

### Changed

- Keep Parse step reads inside the temp folder (ERGO-SEC-006)

## 0.0.37

### Changed

- Refuse cross-site API calls that change things (ERGO-SEC-004)

## 0.0.36

### Changed

- Mount Home Assistant's config read-only (ERGO-SEC-003)

## 0.0.35

### Changed

- Share one temp budget across downloads and keep disk free (ERGO-REL-001)

## 0.0.34

### Changed

- Update useDebounced's ref in an effect, not during render
- Bump the npm-minor-patch group across 1 directory with 5 updates

## 0.0.33

### Changed

- Build the add-on on the official nginx 1.31 alpine image
- Send security headers from nginx (ERGO-SEC-005)

## 0.0.32

### Changed

- Mask step secrets in history, exports and the Database page (ERGO-SEC-002)

## 0.0.31

### Changed

- Bump the cargo-minor-patch group across 1 directory with 7 updates

## 0.0.30

### Changed

- Keep the API off loopback (ERGO-SEC-001)

## 0.0.29

### Changed

- Bump typescript from 6.0.3 to 7.0.2 in /frontend

## 0.0.28

### Changed

- Bump the cargo-minor-patch group across 1 directory with 6 updates

## 0.0.27

### Changed

- Switch to nodejs26

## 0.0.26

### Changed

- Bump the npm-minor-patch group across 1 directory with 6 updates

## 0.0.25

### Changed

- Latest mininija

## 0.0.24

### Changed

- Fix clippy issues

## 0.0.23

### Changed

- Remove warnings

## 0.0.22

### Changed

- Fix format issues
- Better relase process

## 0.0.21

### Changed

- Correct format
- Fix pipeline
- Include repo url
- Fix into iter

## 0.0.20

### Changed

- Add dependabot

## 0.0.19

### Changed

- Fix icon

## 0.0.18

### Changed

- Copy icon

## 0.0.17

### Changed

- Fix icon

## 0.0.16

### Changed

- Redraw icon

## 0.0.15

### Changed

- Custom icon for home assistant

## 0.0.14

### Changed

- Align logo better

## 0.0.13

### Changed

- Add logo to sidebar

## 0.0.12

### Changed

- Add logo

## 0.0.11

### Changed

- Web push

## 0.0.10

### Changed

- Include screenshots

## 0.0.9

### Changed

- CSS issue

## 0.0.8

### Changed

- Format issue fix
- New enhancements

## 0.0.7

### Changed

- Make MQTT optional

## 0.0.6

### Changed

- Updates

## 0.0.5

### Changed

- Include MQTT Tab

## 0.0.4

### Changed

- Inject version info UI

## 0.0.3

### Changed

- Fix issue

## 0.0.2

### Changed

- Updates

## 0.0.1

### Changed

- Updates

## 0.1.0

### Added

- Visual workflow editor (React Flow): palette, drag-and-drop, config panel
  built from each node's schema, live entity picker, cron preview.
- Triggers: state change (real time over the HA WebSocket API), cron
  schedule in HA's time zone, manual.
- MQTT publish node with templates, QoS and retain; broker discovered from
  the Mosquitto add-on.
- Drafts and activated versions; test runs of the draft.
- Run history with each node's input and output.
- `/health` for the container healthcheck and `/ready` for component status.
