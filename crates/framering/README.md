# ferrosky-framering

A ring of frames in shared memory. The daemon of [Ferrosky](https://github.com/acocalypso/ferrosky) writes the pictures of a camera
into it and plugins read them without a copy over the network. Plugins use it through
[`ferrosky-plugin`](https://crates.io/crates/ferrosky-plugin).

Licence: MPL-2.0.
