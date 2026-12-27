# 给目录包增加隔离页面

Rust 进程插件和 Cordis 组件使用同一种页面声明。只需要已有的表单或报表时，保持[声明式入口](navigation.md)即可。需要在一个页面组合试算、指标和说明时，可以使用下面的模板。

## 从三个示例开始

在源码根目录按[开发指南](developing-plugins.md)准备离线依赖，然后构建带页面的示例。

```sh
DEMO="$(mktemp -d)"
python3 -B examples/usage-brief/build.py --pages --output "$DEMO/packages"
```

| 包 | 页面 | 可以验证的行为 |
| --- | --- | --- |
| `rust-quota` | `ui/quota.html` | 填写 10、4、6 后试算，可用 6、申请在额度内。申请改成 7 后不在额度内 |
| `cordis-minimal` | `ui/minimal.html` | 主动读取已保存请求数，空账本返回 0 |
| `usage-brief` | `ui/brief.html` | 分别读取请求数与配额、数据来源说明。配额 0% 与未知分开显示 |

省略 `--pages` 时，前两个包只提供声明式入口，混合包仍提供简报页面。纯 TS 和混合包提供部分同名能力，初次验证建议分开安装。页面随包一起审查和更新。修改模板后要重新生成资源摘要并确认新版计划。

## 清单与模板

下面的导航项属于 `usage-brief-ts` 组件。将它放在目录包根清单的 `navigation` 数组中，并将页面文件及其 SHA-256 列入 `resources`。文件必须是包内的 `ui/*.html` 常规文件。

```json
{
  "plugin": "usage-brief-ts",
  "capability": "brief.show",
  "title": "用量简报",
  "page": "ui/brief.html",
  "queries": ["brief.show", "brief.help"]
}
```

`queries` 至多 16 个，且只能包含本组件自己的公开读取能力。每次点击都要通过当前宿主的授权检查。简报页面只能请求 `brief.show` 和 `brief.help`。由受信的宿主和组件按依赖契约读取账本，页面不能直接调用 `telemetry.summary`、选择其他节点或改写绑定。

使用 UTF-8 和闭合标签。模板只需一个 `main`，也可包在 `html` 和 `body` 内。下面是一个完整的查询模板。

```html
<main style="background-color:#eff6f5; color:#17433f">
  <h1>用量简报</h1>
  <p>仅查询当前目标已保存的账本。</p>
  <section data-query="brief.show" style="border-color:#bdded9">
    <h2>已保存用量</h2>
    <label>请求数<output data-field="requests"></output></label>
    <label>配额<output data-field="quota_percent" data-format="percent"></output></label>
    <button type="button">读取简报</button>
  </section>
</main>
```

- 模板按受限 XML 语法解析。空标签也要闭合，例如 `<input type="number" name="limit" />`。可在开头保留简单的 `<!doctype html>`。不支持 DTD、实体声明、处理指令、注释或命名空间。
- `main` 直接包含一个标题 `h1`、一段说明 `p` 和 1 到 12 个 `section`。标题与说明可省略。每个区块可含 `h2`、`p`、若干 `label` 和一个 `button`。文字取各元素的直接文本。宿主会重新创建控件，忽略其他标签、事件处理属性和外部资源。
- 每个 `label` 只包一个输入或输出控件。输入名和输出字段名须以英文字母开头，只使用英文字母、数字和下划线，至多 48 个字符。常见凭据字段和原型相关名称会被拒绝。不要在页面收集或展示密码、密钥、令牌及会话内容。
- 每个区块最多 12 个输入。`type="text"` 可填短文本，最多 128 个 UTF-16 码元。`type="number"` 接受十进制非负安全整数，可用 `min` 指定下限。由 `value` 提供初始值。宿主从声明中确定字段名，页面只传本次的输入值。
- 查询区块声明 1 到 16 个输出。`data-field` 只选择返回对象自有的顶层标量。布尔值显示为“是”或“否”，缺失、空值、嵌套对象、数组和超过 1024 个 UTF-16 码元的字符串显示为“未知”。`data-format="percent"` 接受 0 到 100 的数值。结果始终作为文本呈现。
- `main` 与 `section` 可以在 `style` 中指定 `color`、`background-color`、`border-color` 的六位十六进制颜色，以及 `padding`、`border-radius` 的 0 到 24 整数像素值。其他声明会被忽略。
- 模板上限为 64 KiB 和 192 个元素。只在用户点击时请求数据。一次只允许一项请求，未完成时其他按钮会停用。读取失败、授权失效或等待超过 30 秒时关闭通道并清空页面。

## 写入和刷新交给宿主

当导航项的主能力本身是写入或刷新，且宿主提供预演入口时，可以用下面的区块替代查询区块。预演区块不声明查询能力或结果字段。

```html
<main>
  <h1>修改阈值</h1>
  <section data-preview="">
    <label>数量<input type="number" name="count" min="1" value="3" /></label>
  </section>
</main>
```

按钮由宿主固定为“前往宿主预演”。点击只会把参数送到当前入口对应的宿主流程。请在宿主界面核对目标、实际操作及影响，再决定是否确认。页面不能指定其他写操作、拿到确认票据、直接写入或读取写入结果。拒绝后不会自动重发。

## 隔离边界

**浏览器只运行宿主随发行包提供的固定脚本。** 模板中的 JavaScript 不会执行。允许第三方脚本控制文档会使页面有机会更改自身位置，即使浏览器禁止顶层跳转。因此宿主只把核准的布局描述传给隔离文档，按白名单重新创建元素。需要计算时请使用插件自身的进程或 Cordis 能力。审核插件程序仍然必要，页面隔离不限制插件进程本身的系统权限。

隔离文档使用 `sandbox="allow-scripts"`，不启用同源访问、弹窗、表单提交或顶层跳转。自己的内容安全策略只允许摘要匹配的固定脚本与样式，禁止额外资源、联网和子框架。使用 `no-referrer`，并在浏览器支持时以 `credentialless` 加载宿主静态文件。页面拿不到控制台的登录凭据。

宿主核对发信窗口、隔离来源、随机会话、目标代号、代际、操作和消息顺序。目标代号只对这次打开的节点、应用和实例有效。结果通过当前文档建立的专用消息端口返回。切换目标、绑定、版本或登录授权，卸载组件、离线或替换文档时，宿主会关闭旧通道并取消未完成读取。迟到的结果不会交给新页面。原有匿名设备关系图仍沿用自己的无脚本隔离方式。

## 验证

从源码根目录运行，使用 Web 工作区锁定的依赖及本机 Chromium。

```sh
npm --prefix apps/web run test -- test/v03/package-frame.test.ts
node apps/web/test/v03/package-frame.mjs
```

浏览器专项使用回环测试页、真实组件和合成的宿主回调，检查独立文档、来源窗口、会话与代际、输入输出范围、预演转交、拒绝后清空和导航销毁。它还会检查静态脚本与样式的 CSP 摘要。真实目录包安装和调用链可按[示例验收步骤](developing-plugins.md)另行核对。
