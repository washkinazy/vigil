# Changelog

## [0.15.0](https://github.com/washkinazy/vigil/compare/v0.14.3...v0.15.0) (2027-01-02)


### Features

* select display power commands for the current compositor ([#72](https://github.com/washkinazy/vigil/issues/72)) ([d41bf5f](https://github.com/washkinazy/vigil/commit/d41bf5f162410cf95147ab8d2c499bdc53e0a149))

## [0.14.3](https://github.com/washkinazy/vigil/compare/v0.14.2...v0.14.3) (2027-01-02)


### Bug Fixes

* make MPRIS lock inhibition opt-in and address Vigil audit findings ([#70](https://github.com/washkinazy/vigil/issues/70)) ([6da0828](https://github.com/washkinazy/vigil/commit/6da082861883d6dd9ee7f646361d5e19b9256a9a))

## [0.14.2](https://github.com/washkinazy/vigil/compare/v0.14.1...v0.14.2) (2027-01-01)


### Bug Fixes

* remove the redundant Vigil tray context menu ([#65](https://github.com/washkinazy/vigil/issues/65)) ([a767fbf](https://github.com/washkinazy/vigil/commit/a767fbf1f9010919bec21b1519f08eee0355c9a6))

## [0.14.1](https://github.com/washkinazy/vigil/compare/v0.14.0...v0.14.1) (2026-12-31)


### Bug Fixes

* use pause as the sole manual idle command ([#63](https://github.com/washkinazy/vigil/issues/63)) ([1a3043b](https://github.com/washkinazy/vigil/commit/1a3043b12dc7376e3fae63ce415b6f55c165db37))

## [0.14.0](https://github.com/washkinazy/vigil/compare/v0.13.2...v0.14.0) (2026-12-31)


### ⚠ BREAKING CHANGES

* vigilctl status --json reports the manual override as pause. Restart vigild and the tray after upgrading.

### Features

* rename manual idle pause and install vigilctl manual ([#61](https://github.com/washkinazy/vigil/issues/61)) ([6c7b8f2](https://github.com/washkinazy/vigil/commit/6c7b8f20ce78a095b0af59befa55764486a7f013))

## [0.13.2](https://github.com/washkinazy/vigil/compare/v0.13.1...v0.13.2) (2026-12-31)


### Bug Fixes

* sharpen Vigil tray icons ([#57](https://github.com/washkinazy/vigil/issues/57)) ([f0f6ee0](https://github.com/washkinazy/vigil/commit/f0f6ee0e124f6af766f9b31df5c69978332f9daf))

## [0.13.1](https://github.com/washkinazy/vigil/compare/v0.13.0...v0.13.1) (2026-12-31)


### Bug Fixes

* simplify Vigil tray controls ([#55](https://github.com/washkinazy/vigil/issues/55)) ([fac7616](https://github.com/washkinazy/vigil/commit/fac7616cbf23ecb58409d869261fecd25f3b7d27))

## [0.13.0](https://github.com/washkinazy/vigil/compare/v0.12.0...v0.13.0) (2026-12-31)


### ⚠ BREAKING CHANGES

* Configure a locker, screen-off run and resume commands, and a suspend run command before starting Vigil.

### Features

* require explicit session action commands ([#52](https://github.com/washkinazy/vigil/issues/52)) ([f06c292](https://github.com/washkinazy/vigil/commit/f06c2922999302af885bdeaa00ca72d92308cb3d))

## [0.12.0](https://github.com/washkinazy/vigil/compare/v0.11.0...v0.12.0) (2026-12-31)


### Features

* support named idle steps and brightness restore ([#50](https://github.com/washkinazy/vigil/issues/50)) ([c4a83c0](https://github.com/washkinazy/vigil/commit/c4a83c04b01a94ed4061ce933b87d1273405c15a))

## [0.11.0](https://github.com/washkinazy/vigil/compare/v0.10.0...v0.11.0) (2026-12-31)


### Features

* add per-app playback inhibition rules ([#46](https://github.com/washkinazy/vigil/issues/46)) ([f8efd26](https://github.com/washkinazy/vigil/commit/f8efd2652408c8eafee304027ad64a62f2e85a5c))

## [0.10.0](https://github.com/washkinazy/vigil/compare/v0.9.1...v0.10.0) (2026-12-31)


### Features

* use KDL for Vigil configuration ([#43](https://github.com/washkinazy/vigil/issues/43)) ([fef5b3b](https://github.com/washkinazy/vigil/commit/fef5b3b6b6c783f85e33df480c20ace51df2c861))

## [0.9.1](https://github.com/washkinazy/vigil/compare/v0.9.0...v0.9.1) (2026-12-31)


### Bug Fixes

* recover idle scheduling after a missed logind resume ([#41](https://github.com/washkinazy/vigil/issues/41)) ([b8105d9](https://github.com/washkinazy/vigil/commit/b8105d92be581e39a56d3e107174d5dcdf56b336))

## [0.9.0](https://github.com/washkinazy/vigil/compare/v0.8.1...v0.9.0) (2026-12-30)


### Features

* support configurable lock commands ([#36](https://github.com/washkinazy/vigil/issues/36)) ([0771de6](https://github.com/washkinazy/vigil/commit/0771de653ea1b2aaff8480f8648dc500297ad125))

## [0.8.1](https://github.com/washkinazy/vigil/compare/v0.8.0...v0.8.1) (2026-12-29)


### Bug Fixes

* **deps:** bump ksni from 0.3.9 to 0.4.0 ([#34](https://github.com/washkinazy/vigil/issues/34)) ([a958daf](https://github.com/washkinazy/vigil/commit/a958daf57e8adda47a304d34545ea962cafc2b85))
* **deps:** bump the cargo-routine group with 7 updates ([#33](https://github.com/washkinazy/vigil/issues/33)) ([d8380dc](https://github.com/washkinazy/vigil/commit/d8380dc81f3ab4b66ad104390b8130c442299ce7))

## [0.8.0](https://github.com/washkinazy/vigil/compare/v0.7.2...v0.8.0) (2026-12-24)


### ⚠ BREAKING CHANGES

* remove the Waybar custom module ([#28](https://github.com/washkinazy/vigil/issues/28))

### Features

* remove the Waybar custom module ([#28](https://github.com/washkinazy/vigil/issues/28)) ([18543cb](https://github.com/washkinazy/vigil/commit/18543cbeefd16aebcbadfb243c4e630c7ebe6b41))

## [0.7.2](https://github.com/washkinazy/vigil/compare/v0.7.1...v0.7.2) (2026-12-24)


### Bug Fixes

* use COPR defaults and make status read-only ([#25](https://github.com/washkinazy/vigil/issues/25)) ([f67839c](https://github.com/washkinazy/vigil/commit/f67839cb904fd628025817d8432ed9b2e02bfa80))

## [0.7.1](https://github.com/washkinazy/vigil/compare/v0.7.0...v0.7.1) (2026-12-24)


### Bug Fixes

* refresh Rust dependencies and harden Vigil ([#23](https://github.com/washkinazy/vigil/issues/23)) ([dffc93d](https://github.com/washkinazy/vigil/commit/dffc93d70ef02b12cef2849130f97b2a94f0dfa8))

## [0.7.0](https://github.com/washkinazy/vigil/compare/v0.6.2...v0.7.0) (2026-11-08)


### Features

* cache media players and add tray scroll controls ([#20](https://github.com/washkinazy/vigil/issues/20)) ([2a70e2d](https://github.com/washkinazy/vigil/commit/2a70e2d6351a66fe3bc413a0046c2378736420c0))

## [0.6.2](https://github.com/washkinazy/vigil/compare/v0.6.1...v0.6.2) (2026-11-08)


### Bug Fixes

* improve command errors and config path fallback ([#19](https://github.com/washkinazy/vigil/issues/19)) ([e9cceaf](https://github.com/washkinazy/vigil/commit/e9cceaf8fd27ae9d0c8de1c284bfd4255489a8ad))

## [0.6.1](https://github.com/washkinazy/vigil/compare/v0.6.0...v0.6.1) (2026-11-07)


### Bug Fixes

* avoid duplicate tray tooltip headings ([#17](https://github.com/washkinazy/vigil/issues/17)) ([035e344](https://github.com/washkinazy/vigil/commit/035e344c07f196bbf9d7c4ac28f92c4ebd76d6c7))

## [0.6.0](https://github.com/washkinazy/vigil/compare/v0.5.1...v0.6.0) (2026-11-07)


### ⚠ BREAKING CHANGES

* simplify caffeine controls and harden idle inhibition ([#15](https://github.com/washkinazy/vigil/issues/15))

### Features

* simplify caffeine controls and harden idle inhibition ([#15](https://github.com/washkinazy/vigil/issues/15)) ([160715c](https://github.com/washkinazy/vigil/commit/160715c9ffddf4cca5bdb7ff60bd5f437cf6a32c))

## [0.5.1](https://github.com/washkinazy/vigil/compare/v0.5.0...v0.5.1) (2026-11-07)


### Bug Fixes

* flatten tray menu and improve status icons ([#13](https://github.com/washkinazy/vigil/issues/13)) ([3f10e4d](https://github.com/washkinazy/vigil/commit/3f10e4d8e08ad220c61caa1415169f62a4571d9d))

## [0.5.0](https://github.com/washkinazy/vigil/compare/v0.4.0...v0.5.0) (2026-11-07)


### Features

* add a tray indicator with timed idle overrides ([#10](https://github.com/washkinazy/vigil/issues/10)) ([8c5c865](https://github.com/washkinazy/vigil/commit/8c5c865c0ab3f16aec26481e13be4dfeee2d1cb3))

## [0.4.0](https://github.com/washkinazy/vigil/compare/v0.3.1...v0.4.0) (2026-11-07)


### Features

* persist manual inhibitors and explain idle decisions ([#9](https://github.com/washkinazy/vigil/issues/9)) ([e58b8c6](https://github.com/washkinazy/vigil/commit/e58b8c673107e3a3a06c93c777715dbf49064f9d))

## [0.3.1](https://github.com/washkinazy/vigil/compare/v0.3.0...v0.3.1) (2026-11-07)


### Bug Fixes

* simplify Waybar status tooltip ([#7](https://github.com/washkinazy/vigil/issues/7)) ([3b29975](https://github.com/washkinazy/vigil/commit/3b29975d1fb4e282c0ab7c7187fea9b4633603a9))

## [0.3.0](https://github.com/washkinazy/vigil/compare/v0.2.0...v0.3.0) (2026-11-07)


### Features

* expose an always-visible Waybar keep-awake toggle ([#5](https://github.com/washkinazy/vigil/issues/5)) ([ed29223](https://github.com/washkinazy/vigil/commit/ed292235d65c7a8a66f3c675d790d5eb69759d3e))

## [0.2.0](https://github.com/washkinazy/vigil/compare/v0.1.0...v0.2.0) (2026-11-07)


### Features

* support independent manual inhibitors ([#2](https://github.com/washkinazy/vigil/issues/2)) ([ef5bfe4](https://github.com/washkinazy/vigil/commit/ef5bfe42c19ded0aeb82e6b3cf499a5bd0097ffb))

## 0.1.0

- Initial Vigil release.
