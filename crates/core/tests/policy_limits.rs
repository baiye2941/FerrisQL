use ferrisql_core::{JudgeConfig, PolicyError, validate_statement};

#[test]
fn union_nodes_count_toward_the_shared_budget() {
    let sql = "SELECT 1 UNION ALL SELECT 2";
    for max_ast_nodes in [6, 7, 8] {
        let config = JudgeConfig {
            max_ast_nodes,
            ..JudgeConfig::default()
        };
        let result = validate_statement(sql, &config);
        if max_ast_nodes < 7 {
            assert!(matches!(
                result,
                Err(PolicyError::Policy { feature }) if feature == "ast_too_complex"
            ));
        } else {
            assert!(result.is_ok(), "{result:?}");
        }
    }
}

#[test]
fn union_depth_is_bounded_without_changing_simple_expression_depth() {
    let sql = "SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4";
    for max_ast_depth in [4, 5, 6] {
        let config = JudgeConfig {
            max_ast_depth,
            ..JudgeConfig::default()
        };
        assert!(validate_statement("SELECT 1", &config).is_ok());
        let result = validate_statement(sql, &config);
        if max_ast_depth < 5 {
            assert!(matches!(
                result,
                Err(PolicyError::Policy { feature }) if feature == "ast_too_deep"
            ));
        } else {
            assert!(result.is_ok(), "{result:?}");
        }
    }
}
