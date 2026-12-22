"""Only pass executable lookup variables to synthetic benchmark processes."""
import os


def child_env(home, **settings):
    # A disposable PARAGMA_HOME alone does NOT isolate provider keys, git
    # configuration, curl defaults, agent sessions, or proxy settings.
    keep = ("PATH", "SYSTEMROOT", "WINDIR", "PATHEXT", "COMSPEC")
    env = {k: os.environ[k] for k in keep if k in os.environ}
    home = os.path.abspath(home)
    env.update(HOME=home, USERPROFILE=home, XDG_CONFIG_HOME=home, PARAGMA_HOME=home,
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
               PARAGMA_AUTONOMY="off", PARAGMA_VECTORS="off", PARAGMA_NO_SYNC="1", TZ="UTC", LC_ALL="C.UTF-8",
               # A dry probe must not contact a provider even if a future
               # fixture accidentally supplies a local key.
               PARAGMA_DECIDE_URL="http://127.0.0.1:1/decisions", NO_PROXY="127.0.0.1")
    env.update(settings)
    return env
