# Autark Terminal's shell integration for zsh. Terminal starts zsh with ZDOTDIR at the folder this is in, as .zshenv: it
# gives ZDOTDIR back, reads your own .zshenv, and hooks in at the first prompt, after your .zshrc. No file of yours is
# changed. See integration.bash for what is told and how.

if [[ -n ${AUTARK_ZDOTDIR+x} ]]; then
    export ZDOTDIR=$AUTARK_ZDOTDIR
    unset AUTARK_ZDOTDIR
else
    unset ZDOTDIR
    # A global zshenv that gives ZDOTDIR a value only when it has none saw ours, so it is read again.
    for __autark_global in /etc/zshenv /etc/zsh/zshenv; do
        [[ -r $__autark_global && $(<$__autark_global) == *ZDOTDIR* ]] && source $__autark_global
    done
    unset __autark_global
fi
[[ -r ${ZDOTDIR:-$HOME}/.zshenv ]] && source ${ZDOTDIR:-$HOME}/.zshenv

if [[ -o interactive ]]; then
    typeset -g __autark_n=0 __autark_start= __autark_end=

    __autark_started() {
        printf '\e]133;C\a\e]666;vte.ext.autark.preexec=%s\e\\' "$__autark_n"
    }

    __autark_pre() {
        local last=$?
        printf '\e]133;D;%s\a\e]133;L\a' "$last"
        printf '\e]666;vte.ext.autark.postexec=%s\e\\' "$((__autark_n * 256 + last))"
        return $last
    }

    __autark_post() {
        local last=$? lines
        __autark_n=$((__autark_n + 1))
        # The marks around your PS1, afresh.
        [[ -n $__autark_start ]] && PS1=${PS1//"$__autark_start"/}
        [[ -n $__autark_end ]] && PS1=${PS1//"$__autark_end"/}
        lines=${PS1//[^$'\n']/}
        # The prompt says this of itself, each time it is drawn: the cursor is then on the line typed at.
        __autark_start="%{$(printf '\e]133;A\a')%}"
        __autark_end="%{$(printf '\e]666;vte.ext.autark.prompt=%s\e\\\e]133;B\a' "$((__autark_n * 256 + (${#lines} + 1) % 256))")%}"
        PS1=$__autark_start$PS1$__autark_end
        return $last
    }

    __autark_install() {
        precmd_functions=(__autark_pre ${precmd_functions:#__autark_install} __autark_post)
        preexec_functions+=(__autark_started)
        __autark_pre
        __autark_post
    }
    typeset -ag precmd_functions preexec_functions
    precmd_functions+=(__autark_install)
fi
