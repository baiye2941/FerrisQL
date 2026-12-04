# 判题引擎

## 整体思路🤔

- 负责导出接口
- 主要逻辑分为两段：1. 执行前检查 SQL 能不能提交给数据库 (AST解析)。 2. 执行后比对结果 (结果比对)。

```mermaid
flowchart LR
    A["提交 SQL"] --> B["validate_statement"]
    B -->|"通过后，由外层 worker 执行 SQL、读取值"| C["normalize_*"]
    C --> D["Cell"]

    D -->|"查询题"| E["比较两份 ResultSet"]
    D -->|"写入题"| F["比较两组 TableSnapshot"]

    E --> G["AC / WA + 差异"]
    F --> G
```

```mermaid
flowchart LR
    markdown["normalize.rs: 原始字节 -> Cell"]
    markdown2["types.rs: Row / ResultSet"]
    markdown3["snapshot.rs: 逐表调用compare_multiset"]
    markdown4["compare.rs: compare_multiset / compare_ordered"]
    markdown5["(CompareVerdict, DiffReprot)"]
    
    markdown --> markdown2
    markdown2 --> markdown4
    markdown3 --> markdown4
    markdown4 --> markdown5
```

## 命名设计(领域设计)

- Cell：单元格；
- Row：行；
- ResultSet：结果集；
- TableSnapshot：表快照；
- validate_statement：验证语句；
- compare_multiset：比较多重集合；
- snapshot_compare：比较快照。

## 数据库类型族

### 对 MySQL 的数据类型进行抽象

- INT、BIGINT → Integer
- DECIMAL → Decimal
- VARCHAR、TEXT → Text
- BLOB、VARBINARY → Bytes

## 驱动值规范化

- 浮点数不能直接用于默认判题, 因为浮点数具有表示误差, 除非使用 CAST 或 ROUND 转成定点小数
- 对 Integer 和 Decimal 规范化: 分离符号和数字 -> 按"."切割, 分为整数和小数部分 -> 小数不为空, 整数可为零
- Date 规范化: YYYY-MM-DD
- Datetime 规范化: YYYY-MM-DD HH:MM:SS.ffffff, 其中 ffffff 是固定六位的秒小数

## 比较实际结果与预期结果，并生成差异报告

- CompareVerdict { Ac: 通过 ; Wa: 失败 }
- DiffKind: 差异报告的类别
- ColumnMismatch: 记录预期列数 expected 和实际列数 actual
- TypeMismatch: 记录出问题的列位置 index, 以及预期和实际的类型类别
- RowSample: 记录哪一行 row 缺少或多出了几份 count
- DuplicateSample: 如果同一行在两边都出现了, 但次数不同, 分别记录两边的次数
- FirstMismatch: 有序比较时, 第一个内容不同的位置, 以及该位置两边各是哪一行

## 自动化测试

- 

## 模块设计

### compare.rs: 学生的查询结果是否等于参考答案

- 行序：没有 ORDER BY 时, 行序不属于答案, 所以需要 bag 比较
- 重复：同一行出现 2 次和 1 次是不同结果, 必须计数, 不能去重
- 列：列数和列类型必须兼容: 列名是否参与比较由策略决定
- 反馈：差异可能很大, 报告必须有上限