# ADR-0003：控制面单体优先

* 状态：已接受，**部分取代（2026-11-29）**——单体仍成立，但部署形态改为单一官方云（[ADR-0008](0008-single-cloud-saas.md)），
  存储从 SQLite 改为 Postgres + Redis（[ADR-0011](0011-data-layer-multi-instance.md)）
* 日期：2026-11-28

## 决策

V1 控制面是一个 axum 服务 + SQLite：认证、设备、配对、会话、信令、审计与 UDP 中继
同进程部署，通过 deploy/docker-compose.yml 单容器运行。

## 理由

* 当前规模下，会话与设备状态强相关，拆服务会引入分布式事务与额外运维；
* SQLite 足够支撑单机数万设备；写入集中在设备心跳与会话状态，可后续替换 PostgreSQL；
  → **2026-11-29 已执行替换**：改 Postgres + Redis，见 [ADR-0011](0011-data-layer-multi-instance.md)；
* 中继与信令同进程便于共享分配表（tag 到两个 peer 槽位），减少一次 RPC。

## 演进路径

1. 读写分离：审计与统计迁出主库；
2. 中继独立部署（无状态 + 分配表下发），按地域扩容；
3. 信令层横向扩展时引入 Redis 保存 presence 与候选，会话表仍以数据库为准。

## 后果

* 单点故障：V1 依赖容器重启与 SQLite 备份；
* 多实例部署需要先完成 presence 外置，文档中标注为后续工作。
