# Cordis runtime dependencies

This runtime requires a local Node.js 24 installation. Node.js is supplied
separately by the operator. The three JavaScript packages below are distributed
under the MIT license. Each package retains its original copyright and license.

| Package | Version | Copyright | License in the runtime |
| --- | --- | --- | --- |
| @deepseek-ai/cordis | 4.3.0 | 2021-present Shigma | `node_modules/@deepseek-ai/cordis/LICENSE` |
| @deepseek-ai/cosmokit | 1.11.0 | 2021-present Shigma | `node_modules/@deepseek-ai/cosmokit/LICENSE` |
| @standard-schema/spec | 1.1.0 | 2024 Colin McDonnell | `node_modules/@standard-schema/spec/LICENSE` |

The source distribution includes the original npm archives under `vendor/`.
Each archive contains its license at `package/LICENSE`. The package lock records
the archive versions and SHA-512 digests. The build copies selected ESM files,
type declarations, metadata and licenses. It does not run npm, package hooks,
the Cordis CLI or optional loaders.
