// Static scripts only. No discovery of local accounts, hosts or commands.
use std::io;

pub(super) fn script(shell: &str) -> io::Result<&'static str> {
    match shell {
        "bash" => Ok(BASH),
        "zsh" => Ok(ZSH),
        "fish" => Ok(FISH),
        _ => Err(super::invalid("--completions requires bash, zsh or fish")),
    }
}

const BASH: &str = r#"_sshift_complete() {
    local cur prev choices i
    COMPREPLY=()
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD-1]}"
    for ((i=1; i<COMP_CWORD; i++)); do
        if [[ "${COMP_WORDS[i]}" == -- ]] && ((i+1 < COMP_CWORD)); then return 0; fi
    done
    case "$prev" in
        --) choices='codex claude agy' ;;
        --lang) choices='auto en ko' ;;
        --completions) choices='bash zsh fish' ;;
        --cwd) return 0 ;;
        *) choices='--help --version --doctor --completions --lang --cwd --local --predict --no-predict --stats --show-pid --' ;;
    esac
    local candidate
    for candidate in $choices; do
        [[ "$candidate" == "$cur"* ]] && COMPREPLY+=("$candidate")
    done
    return 0
}
complete -F _sshift_complete sshift
"#;

const ZSH: &str = r#"#compdef sshift
_sshift_complete() {
    local i
    for ((i=2; i<CURRENT; i++)); do
        if [[ "$words[i]" == -- ]]; then
            if ((i + 1 == CURRENT)); then compadd -- codex claude agy; fi
            return 0
        fi
    done
    case "$words[CURRENT-1]" in
        --lang) compadd -- auto en ko ;;
        --completions) compadd -- bash zsh fish ;;
        --cwd) _directories ;;
        *) compadd -- --help --version --doctor --completions --lang --cwd --local --predict --no-predict --stats --show-pid -- ;;
    esac
}
if [[ "$ZSH_EVAL_CONTEXT" == *:shfunc ]]; then
    _sshift_complete
else
    compdef _sshift_complete sshift
fi
"#;

const FISH: &str = r#"complete -c sshift -f
complete -c sshift -l help -s h -d 'Show usage'
complete -c sshift -l version -s V -d 'Show version'
complete -c sshift -l doctor -d 'Run offline checks'
complete -c sshift -l completions -x -a 'bash zsh fish'
complete -c sshift -l lang -x -a 'auto en ko'
complete -c sshift -l cwd -r -d 'Starting directory on target'
complete -c sshift -l local -d 'Run locally'
complete -c sshift -l predict -d 'Enable previews for this session'
complete -c sshift -l no-predict -d 'Run directly'
complete -c sshift -l stats -d 'Report aggregate edits with --predict'
complete -c sshift -l show-pid -d 'Show relay PID with --predict'
complete -c sshift -n 'test (commandline -opc)[-1] = --' -a 'codex claude agy'
"#;

#[cfg(test)]
mod tests {
    #[test]
    fn scripts_cover_all_modes() {
        for shell in ["bash", "zsh", "fish"] {
            let text = super::script(shell).unwrap();
            for word in [
                "doctor",
                "stats",
                "lang",
                "predict",
                "no-predict",
                "show-pid",
                "completions",
                "local",
                "cwd",
                "codex",
                "claude",
                "agy",
            ] {
                assert!(text.contains(word), "{shell}: {word}");
            }
        }
        assert!(super::script("unsupported").is_err());
    }
}
