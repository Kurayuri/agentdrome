# 两种语言实现同一项能力

[Rust](rust/src/main.rs) 使用进程插件 SDK，[Python](python.py) 仅依赖 Python 3 标准库。两者用不同的插件 ID 实现同一项本机只读操作 `example.double`。输入为 0 到 1,000,000 的整数，输出为它的两倍。两个示例均无跨插件依赖、无授权要求，不会随宿主自动启用。

## 准备

在 Linux 发行目录中运行下面的命令。示例二进制放在 `examples/minimal`，与宿主默认加载的插件分开。

```sh
AD="$PWD/agentdrome"
RUST="$PWD/examples/minimal/agentdrome-example-rust"
```

使用源码时，在工作区根目录构建并改用以下路径。构建全工作区可同时准备宿主所需的内置程序。

```sh
python3 -B scripts/distribution.py build
AD="$PWD/target/debug/agentdrome"
RUST="$PWD/target/debug/agentdrome-example-rust"
```

## 生成和浏览本机索引

以下操作使用新的临时目录。[索引生成器](prepare.py) 从[兼容性清单](compatibility.json)读取声明，复制两个文件并计算 SHA-256。生成和浏览都不会启动候选程序。制作自己的索引时，请按[索引格式](../../docs/framework/plugins.md#索引格式)编写声明，并独立确认来源与摘要。

```sh
DEMO="$(mktemp -d)"
export AGENTDROME_HOME="$DEMO/state"
python3 -B examples/minimal/prepare.py "$DEMO/source" --rust "$RUST"
INDEX="$DEMO/source/index.json"
"$AD" plugin catalog list "$INDEX"
"$AD" plugin catalog install "$INDEX" minimal-rust --version 1.0.0
```

## 核对契约和安装

**下一步将以当前操作系统用户的权限执行程序。** 先审查两个实现和解释器来源。若使用发行包，请通过独立可信渠道核对包摘要，再在包目录执行 `sha256sum --check --quiet SHA256SUMS`。程序变更后重新核对。

[契约检查器](verify.py) 只在给出 `--trust` 后运行两个示例。它为每次请求创建一个独立进程，使用临时 HOME 检查 JSON-RPC 帧、清单、输入和输出、边界值、错误、目标实例及调用阶段。对自建插件，可复制这套用例，按自己的能力替换声明、样本和目标。该检查器只覆盖示例使用的单次只读调用。

```sh
python3 -B examples/minimal/verify.py --rust "$RUST" --trust
sha256sum "$RUST" "$DEMO/source/agentdrome-example-rust"
```

核对预演中的版本、权限和摘要。将 `REVIEWED_PROGRAM_SHA256` 替换为可信原件的 SHA-256，`REVIEWED_PLAN_SHA256` 替换为预演返回的 `plan_sha256`。两项均为 64 位小写十六进制。安装时宿主会运行清单请求，匹配后保持禁用，不会自动授权或修改绑定。

```sh
"$AD" plugin catalog install "$INDEX" minimal-rust --version 1.0.0 \
  --sha256 REVIEWED_PROGRAM_SHA256 --expect REVIEWED_PLAN_SHA256 --trust --apply
"$AD" plugin enable minimal-rust --apply
"$AD" invoke example.double --input '{"value":21}'
"$AD" plugin disable minimal-rust --apply
```

预期结果中的 `doubled` 为 42。可将命令中的插件 ID 改为 `minimal-python`，对照 `examples/minimal/python.py` 的摘要，从预演开始重复一遍。两个实现同时启用时，需显式绑定所选实现。使用完毕可先禁用并解除相应绑定，再执行 `plugin uninstall ID --apply`。示例目录和临时宿主数据由操作者保留或清理。

| 兼容项 | 两个示例的约定 |
| --- | --- |
| 插件版本 | 1.0.0 |
| 进程协议与能力版本 | JSON-RPC 2.0 单行帧，协议 1，能力版本 1 |
| 作用域 | 本机，默认实例，应用不限，`read` 与 `query` |
| 输入输出 | 只接收 `value`，只返回 `doubled` |
| 运行依赖 | Rust 为已构建单文件，Python 需 PATH 上可用的 Python 3 解释器 |
| 未覆盖的能力 | 写入确认、回调授权、流、状态迁移和跨节点调用 |
