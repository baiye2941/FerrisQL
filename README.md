# 基于 Rust + Axum 的 SQL 在线练习自动判题系统

## 1. 本地配置

首次配置时，在仓库根目录复制环境变量模板。已有 `.env` 时，直接编辑该文件。

```sh
cp .env.example .env
```

在 `.env` 中填写数据库名称、普通账号和密码。Compose 在创建容器前检查这四个变量，变量未设置或为空时会报错。

| 变量 | 用途 |
| --- | --- |
| `DB_NAME` | 数据库名称 |
| `DB_USER` | 普通数据库账号 |
| `DB_PASSWORD` | 普通账号的密码 |
| `MYSQL_ROOT_PASSWORD` | MySQL 管理员密码，仅用于数据库初始化 |

Compose 将 `DB_NAME`、`DB_USER` 和 `DB_PASSWORD` 同时用于 MySQL 初始化和服务端配置。`MYSQL_ROOT_PASSWORD` 仅传给数据库容器。

Compose 读取项目目录中的 `.env`。Shell 环境变量会覆盖 `.env` 中的同名配置，修改 `.env` 后仍使用旧值时，应检查变量是否已经由 Shell 导出。`.env` 不得提交到版本库。

启动前可以解析一次配置。`--quiet` 不输出展开后的密码：

```sh
docker compose config --quiet
```

## 2. 启动服务

可通过 Compose 启动服务，也可在宿主机直接运行。两种方式都使用宿主机的 `127.0.0.1:3000`，请选择其中一种。

启动时，`AppConfig::from_env()` 读取 `SERVER_ADDR`、`DB_HOST`、`DB_PORT`、`DB_NAME`、`DB_USER` 和 `DB_PASSWORD`。`SERVER_ADDR` 须包含 IP 地址和端口，`DB_PORT` 的取值范围为 1 到 65535。缺少必填值或格式有误时，服务在绑定端口前报错退出。当前服务端只校验数据库配置，尚未建立数据库连接。

### 2.1 容器启动

使用 Compose 时，`compose.yaml` 为服务容器设置 `SERVER_ADDR=0.0.0.0:3000`、`DB_HOST=db` 和 `DB_PORT=3306`。执行以下命令可启动 MySQL，并在数据库通过健康检查后启动服务端。

```sh
docker compose up -d --build
```

Compose 只向宿主机的 `127.0.0.1:3000` 发布服务端口。公网访问由同机反向代理终止 HTTPS 并转发到该端口。代理运行在容器中时，可以取消服务端端口发布，通过 Compose 网络访问 `server:3000`。服务以非特权用户运行，根文件系统为只读，仅 `/tmp` 使用临时可写目录。

数据库默认只在 Compose 网络内提供 `db:3306`，宿主机无需发布该端口。需要从宿主机连接数据库时，显式加载开发配置：

```sh
docker compose -f compose.yaml -f compose.dev.yaml up -d
```

`compose.dev.yaml` 只把数据库发布到 `127.0.0.1:3306`，局域网中的其他主机无法连接。不需要宿主机连接时使用默认配置。若在宿主机直接运行服务端，可在上述命令末尾加上 `db`，仅启动数据库容器。

### 2.2 宿主机启动

在宿主机直接运行时，`cargo run` 不会自动读取 `.env`。在仓库根目录用 Bash 执行以下命令，按提示输入与 `.env` 一致的数据库名称、普通账号和密码。密码输入时不回显，临时设置的变量只在子 Shell 中生效。

```bash
(
    export SERVER_ADDR=127.0.0.1:3000 DB_HOST=127.0.0.1 DB_PORT=3306
    IFS= read -r -p '数据库名称：' DB_NAME
    IFS= read -r -p '普通账号：' DB_USER
    IFS= read -r -s -p '普通账号密码：' DB_PASSWORD
    printf '\n'
    export DB_NAME DB_USER DB_PASSWORD
    cargo run -p ferrisql-server
)
```

### 2.3 存活检查

两种方式启动后，都可以在另一个终端执行 `curl -i http://127.0.0.1:3000/health/live`。服务正常运行时，响应状态码为 `200`，正文为 `ok`。

## 3. 数据库初始化与重置

MySQL 镜像只在数据目录为空时读取 `MYSQL_DATABASE`、`MYSQL_USER`、`MYSQL_PASSWORD` 和 `MYSQL_ROOT_PASSWORD`。这些值由 `DB_NAME`、`DB_USER`、`DB_PASSWORD` 和 `MYSQL_ROOT_PASSWORD` 提供。

`mysql_data` 卷已有数据时，修改 `.env` 不会修改已有数据库和账号。重启容器或执行 `docker compose up -d --force-recreate` 会保留卷。服务端接入数据库后，修改 `DB_PASSWORD` 会更新服务端的连接密码；MySQL 仍保存旧密码时，新连接会认证失败。

需要保留数据并修改普通账号密码时，先通过当前管理员账号在 MySQL 中修改目标账号，再更新 `.env` 并重新创建使用该密码的客户端服务。MySQL 容器可以继续挂载原卷。

数据库名称无法通过修改初始化变量直接变更。保留数据时，应导出原数据库，创建新数据库并导入，再更新 `DB_NAME`。需要重置本地数据时执行：

```sh
docker compose down -v
```

该命令会删除 Compose 项目声明的卷及卷内全部数据，下次启动才会按当前配置重新初始化。需要保留的数据应先备份，并验证恢复流程。
