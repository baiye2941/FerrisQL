# 判题引擎

判题引擎是 `ferrisql-core` crate，只承载 SQL 判题的领域逻辑，不负责数据库连接和 Tokio 任务，也不判断两段 SQL 是否语义等价。判题分两段执行：执行前用 AST 解析检查 SQL 能不能提交给数据库，执行后比对 Worker 返回的结果。源码位于 [`crates/core/src`](../crates/core/src)，由 `types.rs`、`policy.rs`、`normalize.rs`、`compare.rs`、`snapshot.rs` 五个模块组成，公开接口由 [`lib.rs`](../crates/core/src/lib.rs) 统一再导出。

## 1. 职责边界与数据流

核心 crate 接收已经解码的值，输出判定结果和差异报告。SQL 侧限额（字节数、token 数、AST 预算）由 `validate_statement` 执行，差异样本限额由比较器执行；行数和结果字节数等资源上限由外层 Worker 执行，本 crate 不截断结果。

### 1.1 判题流水线

一条学生提交的 SQL 依次经过准入校验、执行、值规范化和结果比较四个阶段。查询题比较两份 `ResultSet`，写入题比较两组 `TableSnapshot`，两类比较都输出 AC / WA 判定和差异报告。

```mermaid
flowchart LR
    A["提交 SQL"] --> B["validate_statement"]
    B -- 通过后，由外层 worker 执行 SQL、读取值 --> C["normalize_*"]
    C --> D["Cell"]

    D -- 查询题 --> E["比较两份 ResultSet"]
    D -- 写入题 --> F["比较两组 TableSnapshot"]

    E --> G["AC / WA + 差异"]
    F --> G
```

准入阶段的入口是 `validate_statement`，规范化阶段的入口是 `normalize_cell` 和 `normalize_nullable_cell`，比较阶段的入口是 `compare_multiset`、`compare_ordered` 和 `snapshot_compare`。行宽、单元格类型或规范化形式不符合列元数据时，比较器返回 `CompareError`，与判定结果区分开：`CompareVerdict::Wa` 表示学生答案错误，`CompareError` 表示调用方给出的数据违反元数据约定。

### 1.2 比较核心复用关系

无序查询结果和表快照共用 `compare_validated_multiset`。两个入口先按各自的列元数据校验输入，行计数直接借用原始行。快照按表名匹配，并始终要求列名一致。

```mermaid
flowchart LR
    norm["normalize.rs: 原始字节 -> Cell"]
    multi["ResultSet: compare_multiset"]
    snap["TableSnapshot: snapshot_compare"]
    core["compare_validated_multiset"]
    out["CompareVerdict 与 DiffReport"]

    norm --> multi
    norm --> snap
    norm --> ordered["ResultSet: compare_ordered"] --> out
    multi --> core
    snap --> core
    core --> out
```

`compare_validated_multiset` 是 `compare.rs` 的 `pub(crate)` 函数，泛型参数允许 `Row` 和快照行（`Vec<Cell>`）共用同一套多重集合计数与采样逻辑。`compare_ordered` 独立实现位置比较，不经过该核心。

## 2. 领域数据类型

[`types.rs`](../crates/core/src/types.rs) 定义判题流水线各阶段共用的数据形状：`TypeFamily` 描述列级类型族，`Cell` 描述规范化后的单元格，`Row`、`ColumnMeta`、`ResultSet` 描述查询结果，`JudgeConfig` 汇总限额和权限集合。

### 2.1 类型族映射

`TypeFamily` 对 MySQL 数据类型做列级抽象，决定一列接受哪些 `Cell` 变体、两列是否可以互相比较。映射关系如下：

| MySQL 类型 | 类型族 | 规范化单元格 |
| --- | --- | --- |
| INT、BIGINT | `Integer` | `Cell::Decimal` |
| DECIMAL | `Decimal` | `Cell::Decimal` |
| VARCHAR、TEXT | `Text` | `Cell::Text` |
| DATE | `Date` | `Cell::Date` |
| DATETIME | `DateTime` | `Cell::DateTime` |
| BLOB、VARBINARY | `Bytes` | `Cell::Bytes` |
| FLOAT、DOUBLE | `Float` | 拒绝非空值 |
| BOOLEAN | `Boolean` | `Cell::Decimal("0" / "1")` |

整数和小数故意共用数值比较族：`1`、`1.0` 和 `1.00` 都表示为 `Cell::Decimal` 并按数值比较，而文本 `"1"` 仍保持文本类型。`Integer` 与 `Decimal` 互相兼容，其他类型族只能与自身兼容。`TypeFamily::accepts` 决定单元格级校验：所有类型族都接受 `Cell::Null`，`Float` 和 `Unknown` 只接受 `Cell::Null`。

`Cell::Null` 序列化为 `{"kind":"null"}`。其他单元格以 `kind` 标识类型，`value` 保存字符串，`Bytes` 的值以 Base64 传输。数值、日期和日期时间必须使用规范化形式，JSON 解码和编码会拒绝非规范值。列类型还决定数值的合法范围，例如整数列拒绝小数、布尔列只接受 `0` 和 `1`，比较入口会返回 `CompareError::InvalidCellValue`。

### 2.2 命名约定

领域对象的命名对应判题语义，读代码时按此对照：

| 名称 | 含义 |
| --- | --- |
| `Cell` | 规范化后的单元格 |
| `Row` | 结果行，单元格保持数据库列顺序 |
| `ResultSet` | 一次查询的完整结果（列元数据 + 行） |
| `TableSnapshot` | 对一张表的完整观察（列元数据 + 已排序的行） |
| `validate_statement` | 执行前验证语句是否准入 |
| `compare_multiset` | 按多重集合比较结果行 |
| `snapshot_compare` | 比较表快照 |

`Expected` 和 `Actual` 是 `ResultSet` 的别名，分别表示参考答案产生的结果和学生 SQL 实际产生的结果。

### 2.3 判题配置

`JudgeConfig` 汇总策略校验与比较共用的限额和权限集合。表中的默认值来自 `JudgeConfig::default()`。反序列化时必须提供全部字段，未知字段会触发错误。迁移旧配置时需补充 `max_sql_tokens`，移除 `comparison_mode` 和 `text_policy`。

| 字段 | 默认值 | 执行方 | 含义 |
| --- | --- | --- | --- |
| `max_sql_bytes` | 16 384 | `validate_statement` | SQL 文本最大字节数 |
| `max_sql_tokens` | 4 096 | `scan_tokens` | 有效 token 最大数量（空白与注释不计） |
| `max_ast_depth` | 32 | `PolicyVisitor` | AST 最大嵌套深度 |
| `max_ast_nodes` | 2 000 | `PolicyVisitor` | AST 最大节点数 |
| `max_diff_samples` | 20 | 比较器 | 差异报告的样本上限 |
| `max_rows` | 10 000 | 外层 Worker | 结果集或表快照最大行数 |
| `max_result_bytes` | 2 MiB | 外层 Worker | 结果集或表快照最大总字节数 |
| `max_single_row_bytes` | 256 KiB | 外层 Worker | 单行最大字节数 |

外层 Worker 应在读取过程中、保存完整结果前检查单行字节数、累计字节数和行数，明确多表快照的总预算。超限应独立返回资源错误，不得将截断结果用于判题。

权限配置分别约束读表、写表和函数调用。

- `allowed_tables` 列出允许读取的基表。集合为空时，查询仍可使用常量，但读取任何基表都会触发 `table_not_allowed`。
- `target_tables` 列出允许写入的表。每条 DML 必须指定一个获准的目标表，集合为空时所有写入都会被拒绝。
- `allowed_functions` 按 ASCII 大小写不敏感的规则匹配函数名。默认允许 `COUNT`、`SUM`、`AVG`、`MIN`、`MAX`、`ABS`、`ROUND` 和 `COALESCE`。集合为空时拒绝所有函数调用。

## 3. SQL 准入策略

[`policy.rs`](../crates/core/src/policy.rs) 的 `validate_statement` 在 SQL 进入沙箱连接之前解析并校验语句。这是准入检查，不判定答案是否正确。语法错误返回 `PolicyError::Parse`，策略拒绝返回 `PolicyError::Policy`，其 `feature` 字段携带稳定的被拒特性标识（如 `multi_statement`、`function:sleep`）。

### 3.1 校验流水线

校验按字节数、分词、解析、语句类型、写入目标、AST 遍历、读表权限的顺序推进，任何一步失败都立即返回。

```mermaid
flowchart LR
    A[SQL 输入] --> B{超过字节上限?}
    B -- 是 --> E["PolicyError::Policy"]
    B -- 否 --> C[Tokenizer 分词]
    C -- 分词失败 --> P["PolicyError::Parse"]
    C -- 成功 --> S[scan_tokens]
    S -- 拒绝注释或超出 token 上限 --> E
    S -- 通过 --> D[Parser 解析]
    D -- 语法错误或空语句 --> P
    D -- 多条语句 --> E
    D -- 单条语句 --> F[检查语句类型和写入目标]
    F -- 拒绝 --> E
    F -- 通过 --> G[PolicyVisitor 遍历 AST]
    G -- 拒绝 --> E
    G -- 通过 --> H{所有基表都允许读取?}
    H -- 否 --> E
    H -- 是 --> I["合并读写表名并返回 ValidatedStatement"]
```

语句类型与 `TaskType` 一一对应：Query 题只接受 SELECT，Insert、Update、Delete 题只接受同名 DML，交叉一律 `task_type_mismatch`。多语句提交（`multi_statement`）与语法错误区分开，防止一条通道提交多条语句。字符串字面量里的分号不构成第二条语句。

### 3.2 分词与注释过滤

分词时保留原始注释交给 `scan_tokens` 检查，这是 `JudgeDialect` 关闭注释自动展开的原因。MySQL 的注释语法一共五种：`# ...` 和 `-- ...` 行注释、`/* ... */` 块注释、`/*! ... */` 可执行注释、`/*+ ... */` 优化器提示。其中后两种 MySQL 特有构造一律拒绝，普通注释放行；提示标记出现在行注释内部时只是注释文本，不会误判。

`scan_tokens` 同时统计有效 token 数量（空白与注释不计），超过 `max_sql_tokens` 时拒绝。该扫描放在解析之前，畸形 SQL 也无法借注释携带超长载荷绕过限额。

### 3.3 表引用与 CTE 作用域

`validate_statement` 用 `target_tables` 校验写入目标，用 `allowed_tables` 校验查询读取的基表。`INSERT ... SELECT` 或子查询读取写入目标时，该表需要同时出现在两个集合中。`referenced_tables` 包含读取的基表和写入目标。

`PolicyVisitor` 使用作用域栈（`Frame`），按从内到外的顺序查找已完成定义的 CTE。当前定义及后续定义的名称在本层尚不可见。各层都没有可见的同名 CTE 时，该名称按基表接受 `allowed_tables` 校验。准入策略拒绝 `db.orders` 这样的限定表名。表名保留原始大小写，函数名按小写匹配允许列表。

### 3.4 AST 预算与语句选项

解析后，`max_ast_nodes` 统计语句、查询、表因子、关系、表达式、值和 UNION 操作。每个 UNION 节点只计一次；检查集合树时从当前查询深度计算嵌套层数，叶子中的表达式再按原有访问路径检查深度。AST 预算只约束解析后的策略检查。

`PolicyVisitor` 的各 `check_*` 函数只放行简单读写语义：`INSERT IGNORE`、`REPLACE`、`UPDATE ... ORDER BY / LIMIT`、`DELETE ... ORDER BY / LIMIT`、加锁读（`FOR UPDATE`）、递归 CTE、`DISTINCT ON`、窗口函数等扩展选项都被拒绝，被拒特性分别记为 `insert_option`、`update_option`、`delete_option`、`query_option`、`recursive_cte`、`select_option`、`function_option` 等。表达式层拒绝占位符（`variable`）、三段及以上限定列名和 JSON 访问等非题目语义构造，函数调用必须落在 `allowed_functions` 白名单内。VALUES 查询体只有顶层 INSERT 的直接数据源放行。

## 4. 驱动值规范化

[`normalize.rs`](../crates/core/src/normalize.rs) 的 `normalize_cell` 按列类型检查驱动返回的非空值并消除表示差异。`normalize_nullable_cell` 将 SQL `NULL` 转成 `Cell::Null`，其余值遵循同样的规则。格式错误时，`NormalizeError::InvalidValue` 保留传入的列类型和原始文本。文本无法按 UTF-8 解码时，`value` 为固定字符串 `"invalid UTF-8"`。

### 4.1 数值规范化

`Integer` 和 `Decimal` 允许首尾空白和一个前置正负号，整数部分至少有一位十进制数字。`Integer` 拒绝 `1.0`、`1.5` 等带小数点的输入。`Decimal` 允许省略小数部分，写出小数点时必须在其后提供数字。规范化去掉整数部分前导零和小数部分尾随零，整数 `1` 和定点数 `1.00` 都规范化为 `Cell::Decimal("1")`，零的任何符号写法（`-0.000`）折叠为 `"0"`，正号不保留。

`Boolean` 列把 `0` / `false` 折叠为 `Cell::Decimal("0")`，`1` / `true` 折叠为 `Cell::Decimal("1")`，大小写不敏感，其余文本拒绝。`Text` 列原样保留：`"abc"` 与 `"abc "`、`"abc"` 与 `"ABC"` 都是不同的值，规范化不抹掉文本差异。

### 4.2 日期与时间规范化

`Date` 使用 `YYYY-MM-DD` 格式，按公历校验 `0001-01-01` 至 `9999-12-31`。`DateTime` 的日期部分遵循同一规则。`DateTime` 接受 `YYYY-MM-DD HH:MM:SS`，可选的小数点后必须有 1 至 6 位数字。输出统一保留六位秒小数，缺位在右侧补零。

`core` 的日期校验独立于 MySQL 会话的 `sql_mode`。年、月、日任一为零或日期在公历中不存在时，校验失败；闰年按「能被 400 整除，或能被 4 整除但不能被 100 整除」判定。小时、分钟、秒分别限制在 23、59、59 以内。

### 4.3 浮点与二进制值

浮点数具有表示误差，`Float` 列的非空值会触发 `NormalizeError::UnsupportedFloat`。题目应使用 `CAST(expr AS DECIMAL(p, s))` 明确结果精度和小数位数。需要舍入时可先调用 `ROUND`，再转为定点小数。`Bytes` 列不要求内容是合法 UTF-8，二进制数据原样按字节保留。`Unknown` 类型族拒绝任何非空值。

## 5. 结果比较与差异报告

[`compare.rs`](../crates/core/src/compare.rs) 比较结果集并生成差异报告，[`snapshot.rs`](../crates/core/src/snapshot.rs) 把同一套比较逻辑扩展到多表快照。比较器的共同约定：样本只用于反馈，判定基于全部行；采样上限只影响报告内容，不影响 AC / WA。

### 5.1 输入校验

`compare_multiset`、`compare_ordered` 和 `snapshot_compare` 先校验每行的宽度、单元格类型和规范化形式。行宽错误返回 `CompareError::InvalidRowWidth`；`Cell` 变体与列类型不符时返回 `CompareError::InvalidCellType`；变体正确但值不符合规范化形式或列类型范围时返回 `CompareError::InvalidCellValue`。错误中的 `context` 标明预期侧或实际侧，快照还包含表名。`row` 和 `column` 从 0 开始计数。

`Integer`、`Decimal`、`Boolean` 列使用 `Cell::Decimal`，`Text`、`Bytes`、`Date` 和 `DateTime` 列使用同名变体。所有列都接受 `Cell::Null`，`Float` 和 `Unknown` 只接受 `Cell::Null`。值的内容由 `normalize_cell` 和 `normalize_nullable_cell` 规范化。两侧输入各自合法后，比较器才给出判定和差异报告。

### 5.2 行比较语义

调用方按题意选择比较器。`compare_multiset` 始终忽略行序，并保留每行的重复次数。同一行出现 2 次和 1 次会得到不同结果。`compare_ordered` 按位置逐行比较，行序属于答案，用 `first_mismatch` 记录两侧共有位置中第一对内容不同的行。

列层面的约定在两种模式下一致：列数和列类型必须兼容（`Integer` 与 `Decimal` 互相兼容，其余类型族只与自身兼容）；列名是否参与比较由 `ColumnNamePolicy` 决定，`Ignore` 只比较列数、列类型和列位置，`Exact` 还要求列名相同。忽略列名不等于忽略列位置：列顺序不同仍是不同结果。

### 5.3 表快照比较

`TableSnapshot` 是对一张表的完整观察：Worker 必须包含全部列（包括显式主键），并在构造之前按表声明的键对行排序。即使 `rows` 为空，列元数据也必须提供；从第一行推断模式会让两张不兼容的空表看起来相等。

`snapshot_compare` 比较所有被观察的表，而不只是 `affected_rows` 指向的表。这样可以发现 UPDATE 影响了预期行数却改错主键的情况，也能发现语句误改了关联表。快照按表名配对，始终要求列名一致（不受 `ColumnNamePolicy` 影响）；任一侧出现重复表名时直接判 WA，重复表名去重后采样进 `duplicate_tables`；只有一侧存在的表按缺失或多出的整表各记一条行差异。

### 5.4 差异报告结构

`DiffReport` 汇总比较差异，按类别存放结构化的差异样本：

| 类型 | 含义 |
| --- | --- |
| `CompareVerdict` | 判定结果：`Ac` 通过、`Wa` 失败 |
| `DiffKind` | 差异报告的类别：列不兼容、多重集合、有序、快照 |
| `ColumnMismatch` | 预期列数 `expected` 和实际列数 `actual` |
| `ColumnNameMismatch` | `Exact` 策略下出问题的列位置和两侧列名 |
| `TypeMismatch` | 出问题的列位置 `index`，以及预期和实际的类型类别 |
| `RowSample` | 哪一行 `row` 缺少或多出了几份 `count` |
| `DuplicateSample` | 同一行在两边都出现了但次数不同时，分别记录两边的次数 |
| `FirstMismatch` | 有序比较时第一个内容不同的位置，以及该位置两边各是哪一行 |

`expected_cols` / `actual_cols` 和 `expected_rows` / `actual_rows` 记录两侧的列数与行数；快照报告按侧汇总所有表的行数，列数固定为 0。

### 5.5 样本限额

`JudgeConfig.max_diff_samples` 默认值为 20。`DiffReport` 按类别限制样本数，快照中的所有表共用同一份限额：

- `missing` 和 `extra` 合计最多保留 `max_diff_samples` 条，缺失或多出的整张表各占一条。`duplicates` 单独计数，因此上限为 1 时仍可同时报告一条缺失行和一条重复次数差异。
- `type_mismatches` 和 `column_name_mismatches` 各有独立上限。任一侧出现重复表名时，`snapshot_compare` 直接判为 WA，将两侧重复的表名去重并按表名升序采样到 `duplicate_tables`。
- `column_mismatch` 只记录第一处列数差异。`compare_ordered` 用 `first_mismatch` 记录两侧共有位置中第一对内容不同的行。

上限为 0 时，报告省略所有样本，保留 `kind` 和两侧的行数。查询报告还保留两侧的列数，快照报告按侧汇总所有表的行数，列数固定为 0。因限额省略样本或多张表存在列数差异时，`truncated` 为 `true`。样本数恰好达到上限且没有省略时，`truncated` 为 `false`。

## 6. 自动化测试

使用 `cargo xtask test --package ferrisql-core` 运行 core 的测试。除集成测试外，准入策略、值规范化、查询比较和快照比较模块还通过单元测试覆盖 CTE 作用域、类型转换和差异采样等边界行为。

- [`cell_contract.rs`](../crates/core/tests/cell_contract.rs)：单元格合法值、归一化及比较错误定位。
- [`diff_limits.rs`](../crates/core/tests/diff_limits.rs)：差异样本限额、零限额、截断标志和快照共享限额。
- [`dml_tables.rs`](../crates/core/tests/dml_tables.rs)：DML 读写表权限，以及 INSERT 快照的重复行计数和采样顺序。
- [`policy_limits.rs`](../crates/core/tests/policy_limits.rs)：集合查询的节点预算、深度边界和普通表达式兼容性。
