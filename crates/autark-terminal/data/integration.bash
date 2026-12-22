# Autark Terminal's shell integration for bash. Terminal starts bash with `--rcfile` on this file, which bash reads in
# place of ~/.bashrc, so that comes first. No file of yours is changed.
#
# It tells the terminal three things: that a command starts and its number, how the last one ended, and how tall the
# prompt is. Each goes as a custom "termprop" of VTE's (OSC 666), which the app can read; the FinalTerm marks (OSC 133)
# go out too, for VTE's own use.
# VTE drops an OSC 666 that ends in BEL, so those end in ESC \ (the standard string terminator).

[ -r ~/.bashrc ] && . ~/.bashrc

# PS0 is bash 4.4's.
if [[ -z ${__autark_n-} ]] && ((BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 404)); then
    __autark_n=0
    __autark_ps0=

    # First at the prompt, while $? is still the command's. The newline (133;L) comes when its output didn't end in one.
    __autark_pre() {
        local status=$?
        printf '\e]133;D;%s\a\e]133;L\a' "$status"
        printf '\e]666;vte.ext.autark.postexec=%s\e\\' "$((__autark_n * 256 + status))"
        return "$status"
    }

    # Last at the prompt, after whatever of yours sets PS1 has set it.
    __autark_post() {
        local status=$? lines
        __autark_n=$((__autark_n + 1))
        PS0=${PS0-}
        PS0=${PS0#"$__autark_ps0"}
        __autark_ps0='\e]133;C\a\e]666;vte.ext.autark.preexec='$__autark_n'\e\\'
        PS0=$__autark_ps0$PS0
        [[ ${PS1-} == *'133;A'* ]] || PS1='\[\e]133;A\a\]'${PS1-}'\[\e]133;B\a\]'
        # The newlines in PS1, written as such or as \n. One that a command in PS1 prints isn't seen.
        lines=${PS1//'\n'/$'\n'}
        lines=${lines//[!$'\n']/}
        printf '\e]666;vte.ext.autark.prompt=%s\e\\' "$((${#lines} + 1))"
        return "$status"
    }

    if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a'* ]]; then
        PROMPT_COMMAND=(__autark_pre "${PROMPT_COMMAND[@]}" __autark_post)
    else
        # An exported PROMPT_COMMAND goes on to the shells started from this one, which have no such functions: there
        # these two names stand for nothing.
        __autark_first=__autark_pre
        __autark_last=__autark_post
        PROMPT_COMMAND=$'$__autark_first\n'${PROMPT_COMMAND-}$'\n$__autark_last'
    fi
fi
