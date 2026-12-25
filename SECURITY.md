# Security Policy / 安全政策

## Supported Versions / 支持版本

Security fixes are provided for the latest minor release on the `main` branch.

安全修复仅针对 `main` 分支上的最新次版本提供。

| Version | Supported |
| --- | --- |
| 0.2.x | Yes / 支持 |
| < 0.2.0 | No / 不支持 |

## Reporting a Vulnerability / 报告安全漏洞

Please **do not** disclose security vulnerabilities in public issues.

请**不要**在公开 Issue 中披露安全漏洞。

If you discover a vulnerability (for example, arbitrary command execution in custom scripts or openers, path traversal during archive extraction, or privilege/permission issues), please report it privately via [GitHub Security Advisories](https://github.com/kamiertop/ktfm/security/advisories/new).

如果你发现了安全漏洞（例如自定义脚本或打开器中的命令注入、解压时的路径穿越、权限或文件操作安全问题等），请通过 [GitHub Security Advisories](https://github.com/kamiertop/ktfm/security/advisories/new) 私下提交报告。

When reporting, please include:

提交报告时请尽量包含：

- Affected ktfm version or commit hash / 受影响的 ktfm 版本或提交哈希
- Linux distribution, desktop environment, and steps to reproduce / 发行版、桌面环境与复现步骤
- Potential impact and any suggested mitigation / 潜在影响及可能的缓解建议

We will acknowledge receipt as soon as possible and coordinate a fix before public disclosure.

我们会在收到报告后尽快确认，并在公开披露前协调修复与发布。
