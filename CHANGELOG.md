# Changelog

## Unreleased
* Adds `<signal>_checked()` for messages the DBC marks as J1939 (`VFrameFormat` is `J1939PG`, per message or as the file default). It returns the value, or a generated `SignalError` when an unsigned 8, 16 or 32-bit signal holds a J1939 status code: `0xFE..` is an error and `0xFF..` is not available. The raw value is checked before scaling.
* Adds `DBC_VERSION`, the DBC's `VERSION` string: an associated constant of the derived struct, or a module constant from `dbc_all!`.
* Fixes a stale build after a DBC-only edit: the generated code now includes the DBC's bytes, so the compiler tracks the file and a change rebuilds the crate.
* Adds `dbc_all!("path.dbc")`, which generates a type for every message and value table in a DBC file. The derive generates only what a struct field names, which is what an embedded target wants; use this when the DBC already is the list and repeating it in Rust would be a second place to keep in step.
* Fixes `CYCLE_TIME` being generated without `pub`, so it could not be read from outside the module that declared the message.

## 0.1.3
* Allow partial parsing of DBC files to generate what code it can; the can_dbc crate does not support all token types (e.g. `BA_DEF_REL_` and `BA_DEF_DEF_REL_`) but if those are later in the file it's still possible to get at the messages and signals of interest
* Add more tests of signed values for LE/BE aligned cases

## 0.1.2
* Adds support for arrays of messages, so that the same type can be used for all instances.  There is no enforcement that the signals within the messages match, and the client is responsible for deciding which IDs should decode into which array elements.  Typically this would be done for some `id` and `message_array: MessageName[COUNT]` via `message_array[id - MessageName::ID]` after a range check that `id` is within `MessageName::ID..message_array.len()` (shown here as `COUNT`, but can be declared as appropriate for the application).  The IDs do not need to be in a contiguous range, as long as the client maps them to the appropriate array indices.

## 0.1.1
* Adds support for unaligned signals (except big-endian, still a TODO)
* Adds `CYCLE_TIME` constant for messages whose DBC declares them

## 0.1.0
* Initial release with support for encoding and decoding (aligned signals only)
