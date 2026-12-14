use numass_processing::script::{
    check_script, completion_words, host_hover_lines, typecheck_script,
};

#[test]
fn editor_tools_share_the_runtime_definitions_without_gui() {
    let source = "return function(frame: Frame) host.firr(frame[1]) end";
    assert!(!check_script(source).is_empty());
    assert!(typecheck_script(source).is_err());
    assert!(completion_words().iter().any(|word| word == "fir"));
    assert!(
        host_hover_lines()
            .iter()
            .any(|line| line.starts_with("host.fir("))
    );
}
