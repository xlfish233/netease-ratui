# 测试指南

本文档描述项目的测试策略和如何运行测试。

## 测试类型

### 单元测试

单元测试位于源文件中的 `#[cfg(test)]` 模块内，测试单个函数和模块。

```bash
# 运行所有单元测试
cargo nextest run --lib

# 运行特定模块的测试
cargo nextest run --lib netease::models::convert

# 运行特定测试
cargo nextest run test_extract_unikey
```

### 集成测试

集成测试位于 `tests/` 目录，测试多个模块协同工作。

```bash
# 运行所有集成测试
cargo nextest run --tests
```

## 代码覆盖率

使用 `cargo-llvm-cov` 配合 `cargo-nextest` 生成代码覆盖率报告：

```bash
# 安装依赖
cargo install cargo-nextest cargo-llvm-cov
rustup component add llvm-tools-preview

# 生成 HTML 报告
cargo llvm-cov nextest --html --output-dir target/coverage

# 生成 LCOV 报告（用于 CI）
cargo llvm-cov nextest --lcov --output-path coverage/lcov.info
```

覆盖率报告会在 CI 中自动生成并上传到 Codecov。

## 开发工具

### Makefile

项目提供了 Makefile 简化常见任务：

```bash
make help           # 显示所有可用命令
make test           # 运行测试
make fmt            # 格式化代码
make fmt-check      # 检查代码格式
make clippy         # 运行 clippy
make check          # 运行所有检查（fmt + clippy + test）
make coverage       # 生成覆盖率报告
make clean          # 清理构建产物
```

### Pre-commit Hooks

使用 pre-commit 自动在提交前运行检查：

```bash
# 安装 pre-commit（需要 Python）
pip install pre-commit

# 安装 hooks
make install-hooks
# 或
pre-commit install

# 手动运行所有 hooks
make pre-commit
# 或
pre-commit run --all-files
```

## CI/CD

GitHub Actions CI 会自动运行：

1. **格式检查** (`cargo fmt --check`)
2. **Clippy** (`cargo clippy --all-targets -- -D warnings`)
3. **测试** (`cargo nextest run`)
4. **覆盖率** (`cargo llvm-cov nextest --lcov`) - 仅 Linux

## 日志排查

排查播放状态保存/恢复、Seek 等问题时，建议启用更详细的 tracing 输出：

```bash
# 仅开启本项目 trace，降低外部依赖噪音
RUST_LOG=netease_ratui=trace,reqwest=warn,hyper=warn cargo run

# 或使用 CLI 参数（优先级高于 RUST_LOG）
cargo run -- --log-filter "netease_ratui=trace,reqwest=warn,hyper=warn"
```

## 上游 API 排查（协议级复刻 A/B 探测）

`make check` 全绿但运行时 API 报业务错误码时，问题可能在我们的请求、上游接口变更
或上游端点下线。按层取证，一次只动一个变量：

1. **分层定位**：`make check`（静态/单测）→ 二进制冒烟（运行时链路）→ 协议探测（上游）。
2. **协议级复刻**：绕过本项目代码，用脚本按 `src/netease/crypto.rs` 的算法 1:1 复刻
   weapi/eapi 请求直接打真实接口，逐变体 A/B：
   - weapi：AES-128-CBC 两次（`PRESET_KEY` + 随机 base62 密钥）+ RSA no-pad `encSecKey`；
   - eapi：摘要 `md5(nobody{uri}use{json}md5forencrypt)` 拼
     `{uri}-36cd479b6b5-{json}-36cd479b6b5-{digest}` 后 AES-128-ECB，hex 大写，
     `header` 对象放进 JSON。
3. **对照组**：同脚本打一个已知可用的端点（如 `eapi /api/cloudsearch/pc`）。
   变体全挂 + 对照组正常 → 上游端点下线/收紧，不是我们的代码；反之先查自己的参数。
4. **修复口径**：上游能力消失时做最小降级（不挡还活着的路径，失败留告警、可自愈），
   不为死端点造兼容层。验收 = `make check` 全绿 + 冒烟出真数据。

复刻已沉淀为独立 crate `tools/ncm-probe`（自带 weapi/eapi 实现，刻意不共享项目
代码，防止「自家实现有 bug」污染判定；`cargo nextest run --workspace` 含其自洽单测）：

```bash
# 对照组：已知可用端点
cargo run -p ncm-probe -- eapi /api/cloudsearch/pc \
  '{"s":"周杰伦","type":1,"limit":5,"offset":0,"total":true}'

# 待判定端点逐变体试（加密方式、参数组合）
cargo run -p ncm-probe -- weapi /api/register/anonimous \
  "{\"username\":\"$(cargo run -q -p ncm-probe -- anon-username DEVICE_ID)\"}"
cargo run -p ncm-probe -- eapi /api/register/anonimous '{"username":"..."}'
```

eapi 请求的 JSON 自动附带 `header` 对象；个别端点响应体是加密 hex
（`crypto::eapi_res_decrypt_json`）。

案例参考（截至 2026-12-08）：`/api/register/anonimous` 的 weapi/eapi 多变体均返回裸 `{"code":400}`（无 msg），
对照组正常 → 判定上游下线，`ensure_anonymous` 降级为告警（`src/netease/client/mod.rs`）。
注意错误体可能没有 `msg` 字段，排查时务必打印原始响应体。

## WSL 音频（WSLg → Windows 宿主）

WSL 发行版无 `/dev/snd` 时 ALSA 没有硬件设备，唯一通路是 WSLg 自带的 PulseAudio
（`PULSE_SERVER=unix:/mnt/wslg/PulseServer`），声音经 `RDPSink`（module-rdp-sink）
送到 Windows 宿主扬声器。让 rodio（cpal/ALSA 默认设备）走这条通路：

1. 安装 ALSA pulse 插件（Arch/CachyOS：`sudo pacman -S alsa-plugins`，提供
   `/usr/lib/alsa-lib/libasound_module_pcm_pulse.so`；Debian 系为 `libasound2-plugins`）；
2. `~/.asoundrc` 指定默认设备：

```
pcm.!default { type pulse }
ctl.!default { type pulse }
```

3. 验证（三段递进）：
   - 纯 Pulse 通路：`paplay 测试音频`；
   - ALSA→Pulse 通路（应用实际走的路）：`aplay 测试音频`；
   - 应用通路：`cargo run` 播放任意歌曲，宿主扬声器出声。

一键检查（生成测试音，跑 环境 → paplay → aplay → rodio 直放 四级验证）：
`cargo run -p wsl-audio-check`。

## 真机 E2E 清单

自动化测试之外，以下链路需真机验证。脚本化驱动：`cargo run -p tui-e2e --
--keywords 周杰伦`（tmux 注入按键 + 截屏断言跑全链路，未登录时打印二维码等扫码）：

1. **匿名冒烟（无交互）**：`cargo run -- skip-login "关键词" --limit 5`
   返回真实歌曲 JSON = 搜索链路 OK。匿名注册已下线，`ensure_anonymous`
   自动降级属正常（见下）。
2. **登录 E2E（需人工扫码）**：
   - `cargo run -- qr-key` 打印 unikey 与 qrurl；
   - TUI 登录页按 `l` 生成二维码（或用 qrurl 生成），手机网易云 App 扫码确认；
   - 登录成功落盘：数据目录 `netease_state.json` 的 `cookies` 出现 `MUSIC_U`
     （`jq '.cookies | keys' ~/.local/share/netease-ratui/netease_state.json`）；
   - TUI 内验证：搜索页输入关键词回车 → 结果列表 `Tab` 切到 Center、↑↓ 选歌、
     按 `p` 播放（Enter 只用于提交搜索，列表里不触发播放）→ 听声确认（配合
     WSL 音频 runbook）→ 重启后播放状态恢复（`player_state.json`）。
     脚本 `tui-e2e` 覆盖 搜索→选歌→播放→进度；扫码、听声确认、重启后播放
     状态恢复仍需人工。
3. **日志排查**：`--log-filter "netease_ratui=trace,reqwest=warn,hyper=warn"`，
   日志在数据目录 `logs/` 下。

已知上游坑：

- `/api/register/anonimous` 已下线（weapi/eapi 各参数变体均返回裸 `{"code":400}`）；
- API 错误响应可能只有 `code` 没有 `msg`，排查时留存原始响应体。

## 测试最佳实践

1. **单元测试**：测试纯函数和独立逻辑
2. **集成测试**：测试模块间的交互
3. **使用 `assert!` 宏**：提供清晰的错误消息
4. **测试边界条件**：空值、错误输入、极限值
5. **保持测试独立**：每个测试应该独立运行
6. **使用 `tempfile`**：创建临时文件进行文件系统测试

## 当前测试覆盖

- **总测试数**: 577 个（`tools/` 三个工具另有各自的纯函数单测）
- 分模块明细不手工维护，以实时统计为准：`cargo nextest run --list`

## 贡献测试

添加新功能时，请确保：

1. 为公共 API 添加单元测试
2. 为复杂的业务逻辑添加测试
3. 更新此文档说明新增的测试
4. 确保所有测试通过后再提交
