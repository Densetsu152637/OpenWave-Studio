---
section: Fixed
---
- The Limiter and Gate plugins announce a changed lookahead latency in the way CLAP requires, by asking the host to restart them.
- On Windows, hosted VST3 modules now get their exit call when the app closes, which plugins with their own graphics toolkit need to shut down cleanly.
- The Phaser no longer writes subnormal samples while its tail decays.
