# Docker（群晖 / NAS，无桌面）

镜像 / Image: [`ghcr.io/yizhansudashui/uu-remote`](https://github.com/YiZhanSuDaShui/uu-remote/pkgs/container/uu-remote)。

部署与私有镜像认证见[群晖 / NAS 部署指南](../../docs/deploy-nas-docker.md)。
See the [NAS guide](../../docs/deploy-nas-docker.md#english) for deployment and registry authentication.

## 本地构建 / Build locally

在仓库根目录运行。先用可访问私有仓库的 GitHub 账号登录 `gh`。
Run from the repository root after signing in to `gh` with access to the private repository.

```sh
version=v0.2.72
file="uu-remote-linux-$version-x86_64-linux.tar.gz"
context=$(mktemp -d)
gh release download "$version" --repo YiZhanSuDaShui/uu-remote \
  --pattern "$file" --pattern "$file.sha256" --dir "$context" &&
docker build --platform linux/amd64 --file packaging/docker/Dockerfile \
  --build-arg VERSION="$version" --tag uu-remote:local "$context"
rm -rf "$context"
```
