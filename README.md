# MouseClickTool

Windows 鼠标自动点击工具，界面使用 Rust 的 [`cpui`](https://crates.io/crates/cpui) 构建。

除左/右键连点、长按、滚轮和启动程序外，现在「自定义脚本」可以真正运行 `.msck` 脚本了。
下面先说明脚本怎么写，再说明代码是怎么接起来的。

## 写一个 `.msck` 脚本

在界面的第二个下拉框选择 **自定义脚本**，第三行点开文件选择框选中 `.msck` 文件，然后点开始或按快捷键。

脚本是 UTF-8 文本（有无 BOM 都可以），一行一条命令，命令名不区分大小写；
`#` 后面的内容以及空行都会被忽略。例如 [click-and-scroll.msck](scripts/click-and-scroll.msck)：

```text
# 把指针移到 (400, 300)，左键三连击，然后向下滚两格
move 400 300
delay 300
repeat 3
    left_click
    delay 250
end
delay 300
scroll_down 2
```

### 命令

| 命令 | 作用 |
| --- | --- |
| `move x y` | 把指针移到虚拟屏幕坐标 `(x, y)`，单位为像素；主屏左边的副屏可以是负数。 |
| `left_click` / `right_click` | 在当前位置完成一次左键 / 右键的按下并松开。 |
| `left_down` / `left_up` | 按下并保持 / 松开左键，用来拖动或长按。每个 `left_down` 必须配一个 `left_up`。 |
| `right_down` / `right_up` | 同上，作用于右键。 |
| `scroll_up n` / `scroll_down n` | 向上 / 向下滚 `n` 格（`n` 是大于 0 的整数）。 |
| `delay ms` | 等待 `ms` 毫秒，例如 `delay 300` 是 0.3 秒。 |
| `repeat n` … `end` | 把两者之间的命令重复 `n` 次，可以嵌套。`repeat` 和 `end` 各占一行。 |

拖动示例见 [drag.msck](scripts/drag.msck)。所有动作都作用在脚本自己移动到的位置；
`left_down` 后可以接若干 `move`、`delay`，最后用 `left_up` 结束。

### 执行规则

- **整个脚本从上到下执行一遍。** 需要循环就写 `repeat`。自定义脚本的节奏完全由脚本里的
  `delay` 和 `repeat` 决定，所以界面上的 `间隔-毫秒`、点击次数和 `随机扰动` 不参与自定义脚本；
  选中「自定义脚本」时间隔输入框会禁用，底部会显示提示。切回其他模式后这些设置照常生效。
- **定时触发、开始前倒计时、快捷键和停止逻辑继续有效。** 点界面按钮启动会先等 3 秒，
  方便把鼠标移开；用快捷键启动没有这 3 秒。之后还要等到触发日期/时间，才执行脚本的第一步。
- **随时可以停止。** 等待 `delay` 时停止会立刻醒来；只有点击、移动等瞬间动作的 `repeat`
  也会在每条命令之间检查停止。取消、出错或正常结束时如果还按着鼠标键，会自动松开；
  脚本正常跑到结尾却仍按着键（漏写 `*_up`）会松开按键并提示错误。
- **先检查、后执行。** 点开始时读取并解析整个文件，文件读不到、不是 UTF-8、空文件、命令拼写错误、
  参数不对或 `repeat`/`end` 不配对都会直接提示，错误信息带行号，例如 `line 2: unknown command "jump"`，
  不会执行到一半才报错。开始运行后修改文件不会影响当前这一次任务。
- `delay` 是“至少等这么久”，Windows 调度以及注入动作本身的耗时会额外叠加；脚本没有为这些误差做补偿。
  需要精确间隔的重复点击，继续用内置的点击模式 + `间隔-毫秒` / `随机扰动`。
- 坐标和拖动前请先在虚拟机或安全的窗口里试跑。脚本没有“仅作用于本程序”的限制，`move` 会移动系统鼠标。

### 限制

单文件最大 1 MiB；命令和 `repeat` 块合计最多 10 000 个；`repeat` 最多嵌套 16 层，单个
`repeat` 的次数上限是 1 000 000。滚轮每格按 Windows 的 `WHEEL_DELTA = 120` 注入。

目前脚本命令只覆盖鼠标移动、点击、按住/松开和滚轮；键盘注入还没有接入。

## 代码结构

1. **`src/script.rs`：脚本模型和解析器。** `Script::parse` 把文本解析成 `Vec<Step>`，
   `Step` 包含 `Delay`、`MoveTo`、`Click`、`Press`、`Release`、`Scroll` 以及带子步骤的
   `Repeat`。`Script::load(path)` 负责读取文件和限制大小。解析阶段检查行号、参数、嵌套和上限，
   所以执行线程拿到的树一定是合法的。
2. **`src/clicker.rs`：把脚本接进现有任务。**
   `ClickTask::from_config` 在选中自定义脚本时调用 `Script::load`，把解析结果存进 `ClickTask.script`，
   这就是本次任务的快照；`Automation::start` 用 `?` 把错误直接弹回界面，不会启动线程。
   执行时 `execute` 仍先处理开始延迟和定时等待，然后分派到 `run_script`。
   `run_steps` 递归执行 `Step` 树，复用现有 `wait_for` 的取消通道，并用 `HeldButtons` 记录按下的键，
   在正常结束、出错、取消和 `Drop` 四条路径上都保证释放。
3. **`src/mouse_input.rs`：Windows 输入。** 新增 `move_to`（`SetCursorPos`）；点击、按下、松开和滚动
   继续用原来的 `SendInput` 包装。只给脚本新增了移动，内置点击模式仍然不会移动光标。
4. **`src/config_panel.rs`、`locales/*.ftl`：界面。** 自定义脚本时禁用间隔输入，并在原随机扰动/日志的
   位置显示脚本控制节奏的提示。其他模式布局不变。

## 开发

```powershell
cargo test
cargo run
```

`cargo test` 覆盖解析器（完整命令集、嵌套、行号错误、边界）、从配置加载脚本以及原有的点击引擎测试。
