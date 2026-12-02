# 上游 GitHub 记录归档

这是 [VallierDev/uu-remote-linux](https://github.com/VallierDev/uu-remote-linux) 的公开记录快照，不是源代码分支。代码、工作流和许可证在目标仓库的 `main` 与其他原始引用中。

- [Issue 与 PR 索引](ISSUES-AND-PRS.md)：106 个 Issue、165 个 PR，保留上游编号及链接。
- [`api/`](api)：原始 API 数据，包含 Issue、PR、评论、事件、标签、Release 信息，以及 Actions 运行和产物清单。分页响应按页存为嵌套数组。
- [`timelines/`](timelines) 和 [`reviews/`](reviews)：按上游编号保存时间线和 PR 审核。原作者、时间戳、状态及相关链接保留在记录中。
- `upstream.bundle`：上游 Git 快照，包含 2 个分支、105 个 Git 标签和 181 个 `refs/pull/*` 引用。
- 最近 3 个版本（`v0.2.70` 至 `v0.2.72`）的发布说明及附件在[目标 Releases](https://github.com/YiZhanSuDaShui/uu-remote/releases)；其余 Release 在这里保留元数据，不复制附件。
- 私有 GHCR 镜像 `ghcr.io/yizhansudashui/uu-remote` 已复制 `v0.2.70`、`v0.2.71`、`v0.2.72` 和 `latest`，并[核验镜像摘要](https://github.com/YiZhanSuDaShui/uu-remote/actions/runs/46861493342)。新版本由目标仓库的 Release 工作流构建和发布。

Issue 与 PR 没有作为新条目发布，正文中的图片与附件链接仍指向原位置。Actions 的 837 次历史运行和 644 个产物仅保留清单，不导入为目标仓库的运行，也不复制历史 Actions 二进制产物。凭据和上游非公开设置不在归档中。

如需取出某个历史 PR，先下载 `upstream.bundle`，再在本地仓库中运行：

```sh
git bundle verify upstream.bundle
git fetch upstream.bundle 'refs/pull/*:refs/remotes/upstream-pr/*'
```
