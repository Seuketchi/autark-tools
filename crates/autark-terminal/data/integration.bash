# Autark Terminal's shell integration for bash. Terminal starts bash with `--rcfile` on this file, which bash reads in
# place of ~/.bashrc, so that comes first. No file of yours is changed.
#
# It tells the terminal three things: that a command starts and its number, how the last one ended, and, for each
# prompt, its number and how tall it is. Each goes as a custom "termprop" of VTE's (OSC 666), which the app can read;
# the FinalTerm marks (OSC 133) go out too, for VTE's own use.
# VTE drops an OSC 666 that ends in BEL, so those end in ESC \ (the standard string terminator).

# What the terminal itself put in PROMPT_COMMAND (the window title), before your ~/.bashrc adds to it or replaces it.
__autark_given=${PROMPT_COMMAND-}

[ -r ~/.bashrc ] && . ~/.bashrc

# Bash 5.1 runs a PROMPT_COMMAND that is an array, and hands each entry the status and PIPESTATUS of your command, which
# no line after another in one string can have.
if [[ -z ${__autark_n-} ]] && ((BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 501)); then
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
        # This ends in the BEL: what follows it in PS0 is someone else's, and a backslash at the end of ours, as ESC \
        # has, would take the \$ of a \$( ) there for a literal one.
        __autark_ps0='\e]666;vte.ext.autark.preexec='$__autark_n'\e\\\e]133;C\a'
        PS0=$__autark_ps0$PS0
        # The marks around your PS1, afresh: a prompt tool sets it anew each time, another only adds to it.
        PS1=${PS1-}
        PS1=${PS1//'\[\e]133;A\a\]'/}
        PS1=${PS1//"${__autark_end-}"/}
        # The newlines in PS1, written as such or as \n. One that a command in PS1 prints isn't seen.
        lines=${PS1//'\n'/$'\n'}
        lines=${lines//[!$'\n']/}
        # The prompt says this of itself, each time it is drawn: the cursor is then on the line typed at.
        __autark_end='\[\e]666;vte.ext.autark.prompt='$((__autark_n * 256 + (${#lines} + 1) % 256))'\e\\\e]133;B\a\]'
        PS1='\[\e]133;A\a\]'$PS1$__autark_end
        return "$status"
    }

    # What you put after the title gets an entry of its own, or it would see the title's status for your command's.
    __autark_rest=${PROMPT_COMMAND-}
    __autark_title=
    if [[ -n $__autark_given && $__autark_rest == "$__autark_given"[\;$'\n']* ]]; then
        __autark_title=$__autark_given
        __autark_rest=${__autark_rest#"$__autark_given"}
        while [[ $__autark_rest == [\;$' \t\n']* ]]; do __autark_rest=${__autark_rest:1}; done
    fi

    if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a'* ]]; then
        PROMPT_COMMAND=(__autark_pre "${PROMPT_COMMAND[@]}" __autark_post)
    elif [[ ${PROMPT_COMMAND-} == "$__autark_given" ]]; then
        # Nothing of yours in it, so it can stay a string, which reaches the shells started from this one (an array
        # doesn't). Those have no such functions: there these two names stand for nothing, also under `set -u`.
        __autark_first=__autark_pre
        __autark_last=__autark_post
        PROMPT_COMMAND=$'${__autark_first-}\n'${PROMPT_COMMAND-}$'\n${__autark_last-}'
    elif [[ -n $__autark_title ]]; then
        PROMPT_COMMAND=(__autark_pre "$__autark_title" "$__autark_rest" __autark_post)
    else
        PROMPT_COMMAND=(__autark_pre "$__autark_rest" __autark_post)
    fi
    unset __autark_rest __autark_title
fi
unset __autark_given
