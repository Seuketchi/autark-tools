# Autark Terminal's shell integration for fish. Terminal starts fish with `--init-command` sourcing this file. No file of
# yours is changed. See integration.bash for what is told and how.

if status is-interactive; and not set -q __autark_n
    set -g __autark_n 0
    set -g __autark_prompts 0

    function __autark_started --on-event fish_preexec
        set -g __autark_n (math $__autark_n + 1)
        printf '\e]133;C\a\e]666;vte.ext.autark.preexec=%s\e\x5c' $__autark_n
    end

    function __autark_finished --on-event fish_postexec
        set -l last $status
        printf '\e]133;D;%s\a' $last
        printf '\e]666;vte.ext.autark.postexec=%s\e\x5c' (math "$__autark_n * 256 + $last")
    end

    # Your prompt is wrapped at the first one shown, when config.fish has had its say.
    function __autark_install --on-event fish_prompt
        functions -e __autark_install
        functions -q fish_prompt; or return
        functions -c fish_prompt __autark_users_prompt
        function fish_prompt
            # Before anything else, so that your prompt sees your command's $status and $pipestatus.
            set -l shown (__autark_users_prompt | string collect)
            printf '\e]133;L\a\e]133;A\a%s\e]133;B\a' $shown
            # Its number, one more each time it is drawn, and how many lines it has.
            set -g __autark_prompts (math $__autark_prompts + 1)
            printf '\e]666;vte.ext.autark.prompt=%s\e\x5c' (math "$__autark_prompts * 256 + "(count (string split \n -- $shown)))
        end
    end
end
