#!/bin/sh
# 重新生成第三方许可证文本。
set -eu

cd "$(dirname "$0")/.."

cargo about generate --workspace --offline about.hbs --output-file THIRD_PARTY_LICENSES.html
