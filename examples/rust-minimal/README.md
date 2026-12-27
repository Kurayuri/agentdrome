# 给已有的 v1 服务写一个 Rust 插件

[`rust-odd`](src/main.rs) 通过同步 `Context::call` 调用[原有 Rust 示例](../minimal/README.md)的 `example.double`，再加一得到从零开始编号的奇数。输入 `{"value":20}`，输出 `{"odd":41}`。只在本机计算，不访问账号或网络。

`Manifest::requires` 声明可以请求哪个服务，`Capability::inject` 指出哪项能力必须等它就绪。`example.double` 仅限本机使用，还需单独授予回调权限。缺少提供者、撤权或停用提供者时，`example.odd` 等待依赖，`example.odd.help` 仍可调用。旧版 v1 提供者可以沿用原二进制。新插件的计算能力要求宿主支持[必需依赖确认](../../docs/framework/plugins.md)。

## 单独构建

在源码根目录执行。需要 Rust 1.90 或更新版本、系统链接器和本地 Cargo 缓存中的锁定依赖。示例有自己的工作区和锁文件，直接使用源码树里的 SDK 与契约，无需构建宿主、Web 或安装 Node.js。

```sh
DEMO="$(mktemp -d)"
CARGO_TARGET_DIR="$DEMO/build" cargo build --locked --offline \
  --manifest-path examples/rust-minimal/Cargo.toml
ODD="$DEMO/build/debug/agentdrome-example-odd"
sha256sum "$ODD"
```

安装时只需这个可执行文件。已有控制台可按照[插件与套件](../../docs/v0.3/plugins.md)上传、授权、启用及绑定。**核对来源、代码和摘要后再信任程序，读取 v1 清单就会以服务用户身份执行它。**

## 在临时节点验证

以下开发命令假定已有配套宿主和提供者。使用已解压的 Linux 包时，把 `AD` 和 `DOUBLE` 改为包内 `agentdrome` 与 `examples/minimal/agentdrome-example-rust` 的绝对路径。

```sh
AD="$PWD/target/debug/agentdrome"
DOUBLE="$PWD/target/debug/agentdrome-example-rust"
export AGENTDROME_HOME="$DEMO/state"
"$AD" init --role standalone --name rust-demo
"$AD" plugin install "$ODD" --trust
"$AD" plugin enable rust-odd --apply
"$AD" invoke example.odd.help
"$AD" --json plugin resolve example.odd
```

此时计算能力应显示 `waiting` 和 `missing`。安装提供者后，只授权调用它的这一项能力。绑定限定为 `default` 实例。

```sh
"$AD" plugin install "$DOUBLE" --trust
"$AD" plugin enable minimal-rust --apply
"$AD" plugin authorize rust-odd --allow example.double --apply
"$AD" plugin bind example.double minimal-rust --instance default --apply
"$AD" plugin bind example.odd rust-odd --instance default --apply
"$AD" invoke example.odd --input '{"value":20}'
"$AD" plugin disable minimal-rust --apply
"$AD" invoke example.odd.help
"$AD" plugin disable rust-odd --apply
```

示例保留临时目录 `$DEMO` 供核对。自动验收可运行 `python3 -B tests/framework/v03/rust_sdk.py --bin "$AD" -v`。使用解压包时为此命令设置 `AGENTDROME_TEST_EXAMPLES` 指向包内 `examples` 目录。加 `--legacy 文件路径` 可改用本次架构基线冻结的 0.2.1 提供者，测试会先核对[原始摘要](../../docs/v0.3/baseline-inventory.json)。
