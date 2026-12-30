//! A derive-macro which produces code to access signals within CAN
//! messages, as described by a `.dbc` file.  The generated code has
//! very few dependencies: just core primitives and `[u8]` slices, and
//! is `#[no_std]` compatible.
//!
//! # Changelog
//! [CHANGELOG.md]
//!
//! # Example
//! Given a `.dbc` file containing:
//!
//! ```text
//! BO_ 1023 SomeMessage: 4 Ecu1
//!  SG_ Unsigned16 : 16|16@0+ (1,0) [0|0] "" Vector__XXX
//!  SG_ Unsigned8 : 8|8@1+ (1,0) [0|0] "" Vector__XXX
//!  SG_ Signed8 : 0|8@1- (1,0) [0|0] "" Vector__XXX
//! ```
//! The following code can be written to access the fields of the
//! message:
//!
//! ```
//! pub use dbc_data::*;
//!
//! #[derive(DbcData, Default)]
//! #[dbc_file = "tests/example.dbc"]
//! struct TestData {
//!     some_message: SomeMessage,
//! }
//!
//! fn test() {
//!     let mut t = TestData::default();
//!
//!     assert_eq!(SomeMessage::ID, 1023);
//!     assert_eq!(SomeMessage::DLC, 4);
//!     assert!(t.some_message.decode(&[0xFE, 0x34, 0x56, 0x78]));
//!     assert_eq!(t.some_message.signed8, -2);
//!     assert_eq!(t.some_message.unsigned8, 0x34);
//!     assert_eq!(t.some_message.unsigned16, 0x5678); // big-endian
//! }
//! ```
//! See the test cases in this crate for examples of usage.
//!
//! # Code Generation
//! This crate is aimed at embedded systems where typically some
//! subset of the messages and signals defined in the `.dbc` file are
//! of interest, and the rest can be ignored for a minimal footpint.
//! If you need to decode the entire DBC into rich (possibly `std`-dependent)
//! types to run on a host system, there are other crates for that
//! such as `dbc_codegen`.
//!
//! ## Messages
//! As `.dbc` files typically contain multiple messages, each of these
//! can be brought into scope by referencing their name as a type
//! (e.g. `SomeMessage` as shown above) and this determines what code
//! is generated.  Messages not referenced will not generate any code.
//!
//! To generate *every* message and value table in a file instead, use
//! [`dbc_all!`].  There is no struct to write:
//!
//! ```ignore
//! mod flex {
//!     dbc_data::dbc_all!("dbcs/amiga_flex.dbc");
//! }
//! ```
//!
//! Use it when the DBC already is the list of messages you care about.
//! Use the derive when you want a minimal footprint, or need
//! `#[dbc_signals]` to narrow a message to a few signals.
//!
//! When a range of message IDs contain the same signals, such as a
//! series of readings which do not fit into a single message, then
//! declaring an array will allow that type to be used for all of them.
//!
//! # Signals
//! For cases where only certain signals within a message are needed, the
//! `#[dbc_signals]` attribute lets you specify which ones are used.
//!
//! ## Types
//! Single-bit signals generate `bool` types, and signals with a scale factor
//! generate `f32` types.  All other signals generate signed or unsigned
//! native types which are large enough to fit the contained values, e.g.
//! 13-bit signals will be stored in a `u16` and 17-bit signals will be
//! stored in a `u32`.
//!
//! # Functionality
//! * Decode signals from PDU into native types
//!     * const definitions for `ID: u32`, `DLC: u8`, `EXTENDED: bool`,
//!       and `CYCLE_TIME: usize` when present
//! * `DBC_VERSION: &str`, the `VERSION` line of the DBC: an associated
//!   constant of the derived struct, or a module constant from `dbc_all!`
//! * A DBC edit rebuilds the crate that uses it
//! * `<signal>_checked()` for J1939 messages (see below)
//! * Encode signals into PDU (all alignments and byte orders)
//!
//! # J1939 status codes
//! J1939 keeps the top of each raw range for status codes: `0xFE` / `0xFF`
//! for one byte, `0xFE00..` / `0xFF00..` for two bytes, and
//! `0xFE000000..` / `0xFF000000..` for four bytes. For a message the DBC marks
//! as J1939 (`VFrameFormat` is `J1939PG`), each unsigned 8, 16 or 32-bit
//! signal gets `<signal>_checked()`. It returns the decoded value, or a
//! `SignalError` that says the sender reported an error or no value. The
//! macro generates `SignalError` once, in the module of the expansion.
//!
//! # TODO
//! * Generate dispatcher for decoding based on ID (including ranges)
//! * Enforce that arrays of messages contain the same signals
//! * Support multiplexed signals
//! * Emit `enum`s for value-tables, with optional type association (basic VAL_TABLE_ support done)
//! * (Maybe) scope generated types to a module
//!
//! # License
//! [LICENSE-MIT]
//!

extern crate proc_macro;
use can_dbc::{
    AttributeValuedForObjectType, ByteOrder, DBC, MessageId, Signal, ValueType,
};
use proc_macro2::TokenStream;
use quote::{TokenStreamExt, quote};
use std::{collections::BTreeMap, fs::read};
use syn::{
    Attribute, Data, DeriveInput, Expr, Field, Fields, Ident, Lit, Meta,
    Result, Type, parse_macro_input, spanned::Spanned,
};

/// Convert a string to snake_case.
///
/// Handles PascalCase, camelCase, SCREAMING_SNAKE_CASE, and mixtures:
///   "VCU0Tx1TCU0" → "vcu0_tx1_tcu0"
///   "ROBOT_COMMAND" → "robot_command"
///   "StatusIbxFlow" → "status_ibx_flow"
///   "already_snake" → "already_snake"
fn to_snake_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    let mut prev_was_upper = false;
    let mut prev_was_underscore = true; // treat start as boundary

    for (i, ch) in s.chars().enumerate() {
        if ch == '_' {
            if !out.is_empty() && !prev_was_underscore {
                out.push('_');
            }
            prev_was_upper = false;
            prev_was_underscore = true;
            continue;
        }

        if ch.is_uppercase() {
            let next_is_lower = s[i + ch.len_utf8()..]
                .chars()
                .next()
                .is_some_and(|c| c.is_lowercase());

            // Insert underscore before:
            //  - a capital that starts a new word (preceded by lowercase)
            //  - a capital in a run of capitals followed by lowercase (e.g. "TCU0")
            if !prev_was_underscore
                && ((!prev_was_upper) || (prev_was_upper && next_is_lower))
            {
                out.push('_');
            }

            out.push(ch.to_lowercase().next().unwrap());
            prev_was_upper = true;
        } else {
            out.push(ch);
            prev_was_upper = false;
        }
        prev_was_underscore = false;
    }
    out
}

/// Normalize DBC file content to work around can-dbc parser quirks:
/// - "BS_ :" → "BS_:" (parser requires no space before colon)
/// - Remove blank lines between BO_/SG_ blocks (parser chokes on them)
/// - Normalize SG_ indentation to single space
/// - Ensure trailing newline
fn normalize_dbc(input: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut in_messages = false;

    for line in input.lines() {
        let trimmed = line.trim();

        // Fix "BS_ :" → "BS_:"
        if trimmed.starts_with("BS_") && trimmed.contains(':') {
            lines.push(line.replace("BS_ :", "BS_:"));
            continue;
        }

        // Track whether we're in the message definition section
        if trimmed.starts_with("BO_") {
            in_messages = true;
        }

        // Skip blank lines only within the message section
        if trimmed.is_empty() && in_messages {
            continue;
        }

        // Normalize SG_ indentation and ensure space before colon
        if trimmed.starts_with("SG_") {
            // "SG_ NAME:" → "SG_ NAME :" (parser needs space before colon)
            let fixed = if let Some(pos) = trimmed.find(':') {
                if pos > 0 && trimmed.as_bytes()[pos - 1] != b' ' {
                    format!("{} :{}", &trimmed[..pos], &trimmed[pos + 1..])
                } else {
                    trimmed.to_string()
                }
            } else {
                trimmed.to_string()
            };
            lines.push(format!(" {fixed}"));
        } else {
            lines.push(line.to_string());
        }
    }

    // Ensure trailing newline
    let mut result = lines.join("\n");
    if !result.ends_with('\n') {
        result.push('\n');
    }
    result
}

struct DeriveData<'a> {
    /// Name of the struct we are deriving for. `None` when there is no
    /// struct, i.e. the `dbc_all!` path.
    #[allow(dead_code)]
    name: Option<&'a Ident>,
    /// The parsed DBC file
    dbc: can_dbc::DBC,
    /// Where the DBC was read from, so the compiler can track it
    path: std::path::PathBuf,
    /// All of the messages to derive
    messages: BTreeMap<String, MessageInfo<'a>>,
}

struct MessageInfo<'a> {
    id: u32,
    extended: bool,
    index: usize,
    ident: Ident,
    /// `#[dbc_signals]` and friends, from the struct field this message was
    /// named by. Empty when nothing named it — see [`DeriveData::all`].
    attrs: &'a [Attribute],
    cycle_time: Option<usize>,
    /// The DBC marks the message as J1939 (`VFrameFormat` is `J1939PG`).
    j1939: bool,
}

/// Filter signals based on #[dbc_signals] list
struct SignalFilter {
    names: Vec<String>,
}

impl SignalFilter {
    /// Create a signal filter from a message's attribute
    fn new(message: &MessageInfo) -> Self {
        let mut names: Vec<String> = vec![];
        if let Some(attrs) = parse_attr(message.attrs, "dbc_signals") {
            let list = attrs.split(",");
            for name in list {
                let name = name.trim();
                names.push(name.to_string());
            }
        }
        Self { names }
    }

    /// Return whether a signal should be used, i.e. whether it is
    /// in the filter list or the list is empty
    fn use_signal(&self, name: impl Into<String>) -> bool {
        if self.names.is_empty() {
            return true;
        }
        let name = name.into();
        self.names.contains(&name)
    }
}

/// Information about signal within message
struct SignalInfo<'a> {
    signal: &'a Signal,
    ident: Ident,
    ntype: Ident,
    utype: Ident,
    start: usize,
    width: usize,
    nwidth: usize,
    scale: f32,
    signed: bool,
}

impl<'a> SignalInfo<'a> {
    fn new(signal: &'a Signal, message: &MessageInfo) -> Self {
        let name = to_snake_case(signal.name());
        let signed = matches!(signal.value_type(), ValueType::Signed);
        let width = *signal.signal_size() as usize;
        let scale = *signal.factor() as f32;

        // get storage width of signal data
        let nwidth = match width {
            1 => 1,
            2..=8 => 8,
            9..=16 => 16,
            17..=32 => 32,
            _ => 64,
        };

        let utype = if width == 1 {
            "bool"
        } else {
            &format!("{}{}", if signed { "i" } else { "u" }, nwidth)
        };

        // get native type for signal
        let ntype = if scale == 1.0 { utype } else { "f32" };

        Self {
            signal,
            ident: Ident::new(&name, message.ident.span()),
            ntype: Ident::new(ntype, message.ident.span()),
            utype: Ident::new(utype, message.ident.span()),
            start: *signal.start_bit() as usize,
            scale,
            signed,
            width,
            nwidth,
        }
    }

    /// Generate the code for extracting signal bits using an
    /// accumulator pattern that handles all alignment cases uniformly.
    fn extract_bits(&self) -> TokenStream {
        let utype = &self.utype;
        let le = self.signal.byte_order() == &ByteOrder::LittleEndian;
        let width = self.width;

        let mut ts = TokenStream::new();

        if le {
            let start_byte = self.start / 8;
            let s_off = self.start % 8;
            let end_bit = self.start + width - 1;
            let end_byte = end_bit / 8;
            let e_off = end_bit % 8;

            // Accumulate masked bytes into u64
            ts.append_all(quote! { let mut acc: u64 = 0; });
            for b in start_byte..=end_byte {
                let idx = b - start_byte;
                if start_byte == end_byte {
                    // single byte: mask both ends
                    let mask = ((0xFFu16 << s_off as u16)
                        & (0xFFu16 >> (7 - e_off as u16)))
                        as u8;
                    ts.append_all(quote! {
                        acc |= ((pdu[#b] & #mask) as u64) << (8 * #idx);
                    });
                } else if b == start_byte {
                    let mask = (0xFFu16 << s_off as u16) as u8;
                    ts.append_all(quote! {
                        acc |= ((pdu[#b] & #mask) as u64) << (8 * #idx);
                    });
                } else if b == end_byte {
                    let mask = (0xFFu16 >> (7 - e_off as u16)) as u8;
                    ts.append_all(quote! {
                        acc |= ((pdu[#b] & #mask) as u64) << (8 * #idx);
                    });
                } else {
                    ts.append_all(quote! {
                        acc |= (pdu[#b] as u64) << (8 * #idx);
                    });
                }
            }
            // Shift and mask to extract the value
            let mask_expr = if width == 64 {
                quote! { u64::MAX }
            } else {
                quote! { ((1u64 << #width) - 1) }
            };
            ts.append_all(quote! {
                let v = ((acc >> #s_off) & #mask_expr) as #utype;
            });
        } else {
            // Big-endian (Motorola): per-bit gather, MSB first.
            // In DBC format, start_bit for BE is the Motorola bit
            // position of the MSB: byte = sb/8, bit_in_byte = sb%8.
            // Walk: bit-1, wrapping from 0 to 7 of the next byte.
            let sb = self.start;
            ts.append_all(quote! {
                let mut raw: u64 = 0;
                {
                    let mut byte = (#sb / 8) as usize;
                    let mut bit = (#sb % 8) as i32;
                    let mut i = 0usize;
                    while i < #width {
                        let b = ((pdu[byte] >> (bit as u8)) & 1) as u64;
                        raw |= b << (#width - 1 - i);
                        bit -= 1;
                        if bit < 0 { bit = 7; byte += 1; }
                        i += 1;
                    }
                }
            });
            ts.append_all(quote! {
                let v = raw as #utype;
            });
        }

        // Sign-extend for signed values with fewer bits than storage
        if self.signed && self.width < self.nwidth {
            let width = self.width;
            ts.append_all(quote! {
                let v = (((v as i64) << (64 - #width)) >> (64 - #width)) as #utype;
            });
        }

        ts.append_all(quote! { v });
        quote! { { #ts } }
    }

    fn gen_decoder(&self) -> TokenStream {
        let name = &self.ident;
        if self.width == 1 {
            // boolean
            let byte = self.start / 8;
            let bit = self.start % 8;
            quote! {
                self.#name = (pdu[#byte] & (1 << #bit)) != 0;
            }
        } else {
            let value = self.extract_bits();
            let ntype = &self.ntype;
            if !self.is_float() {
                quote! {
                    self.#name = #value as #ntype;
                }
            } else {
                let scale = self.scale;
                let offset = *self.signal.offset() as f32;
                quote! {
                    self.#name = (#value as f32) * #scale + #offset;
                }
            }
        }
    }

    fn gen_encoder(&self) -> TokenStream {
        let name = &self.ident;
        let bit = self.start % 8;
        let width = self.width;

        if width == 1 {
            // boolean
            let byte = self.start / 8;
            return quote! {
                let mask: u8 = (1 << #bit);
                if self.#name {
                    pdu[#byte] |= mask;
                } else {
                    pdu[#byte] &= !mask;
                }
            };
        }

        let utype = &self.utype;
        let le = self.signal.byte_order() == &ByteOrder::LittleEndian;

        let mut ts = TokenStream::new();
        if self.is_float() {
            let scale = self.scale;
            let offset = self.signal.offset as f32;
            ts.append_all(quote! {
                let v = (((self.#name - #offset) * (1.0 / #scale)).round()) as #utype;
            });
        } else {
            ts.append_all(quote! {
                let v = self.#name;
            });
        }

        if le {
            let start_byte = self.start / 8;
            let s_off = self.start % 8;
            let end_bit = self.start + width - 1;
            let end_byte = end_bit / 8;
            let e_off = end_bit % 8;

            // Mask value to signal width and shift into position
            let mask_expr = if width == 64 {
                quote! { u64::MAX }
            } else {
                quote! { ((1u64 << #width) - 1) }
            };
            if self.signed {
                ts.append_all(quote! {
                    let mut val: u64 = (((v as i64) as i128 & ((1i128 << #width) - 1)) as u64);
                });
            } else {
                ts.append_all(quote! {
                    let mut val: u64 = (v as u64) & #mask_expr;
                });
            }
            ts.append_all(quote! {
                val <<= #s_off;
            });

            // Write each byte with proper masking
            for b in start_byte..=end_byte {
                let idx = b - start_byte;
                if start_byte == end_byte {
                    let mask = ((0xFFu16 << s_off as u16)
                        & (0xFFu16 >> (7 - e_off as u16)))
                        as u8;
                    ts.append_all(quote! {
                        pdu[#b] = (pdu[#b] & !#mask)
                            | ((((val >> (8 * #idx)) & 0xFF) as u8) & #mask);
                    });
                } else if b == start_byte {
                    let mask = (0xFFu16 << s_off as u16) as u8;
                    ts.append_all(quote! {
                        pdu[#b] = (pdu[#b] & !#mask)
                            | (((val >> (8 * #idx)) & 0xFF) as u8 & #mask);
                    });
                } else if b == end_byte {
                    let mask = (0xFFu16 >> (7 - e_off as u16)) as u8;
                    ts.append_all(quote! {
                        pdu[#b] = (pdu[#b] & !#mask)
                            | (((val >> (8 * #idx)) & 0xFF) as u8 & #mask);
                    });
                } else {
                    ts.append_all(quote! {
                        pdu[#b] = ((val >> (8 * #idx)) & 0xFF) as u8;
                    });
                }
            }
        } else {
            // Big-endian (Motorola): per-bit scatter, MSB first.
            let sb = self.start;
            let mask_expr = if width == 64 {
                quote! { u64::MAX }
            } else {
                quote! { ((1u64 << #width) - 1) }
            };
            if self.signed {
                ts.append_all(quote! {
                    let val: u64 = (((v as i64) as i128 & ((1i128 << #width) - 1)) as u64);
                });
            } else {
                ts.append_all(quote! {
                    let val: u64 = (v as u64) & #mask_expr;
                });
            }
            ts.append_all(quote! {
                {
                    let mut byte = (#sb / 8) as usize;
                    let mut bit = (#sb % 8) as i32;
                    let mut i = 0usize;
                    while i < #width {
                        let src = ((val >> (#width - 1 - i)) & 1) as u8;
                        if src == 1 {
                            pdu[byte] |= 1u8 << (bit as u8);
                        } else {
                            pdu[byte] &= !(1u8 << (bit as u8));
                        }
                        bit -= 1;
                        if bit < 0 { bit = 7; byte += 1; }
                        i += 1;
                    }
                }
            });
        }
        ts
    }

    fn is_float(&self) -> bool {
        self.scale != 1.0
    }

    /// `<signal>_checked()` for an unsigned 8, 16 or 32-bit J1939 signal.
    fn gen_checked(&self) -> Option<TokenStream> {
        if self.signed || !matches!(self.width, 8 | 16 | 32) {
            return None;
        }
        let name = &self.ident;
        let ntype = &self.ntype;
        let checked = Ident::new(&format!("{name}_checked"), name.span());
        // The field holds the decoded value. Undo scale and offset to get
        // the raw value back. `as` rounds toward zero, so add 0.5 first.
        let raw = if self.is_float() {
            let scale = self.scale;
            let offset = *self.signal.offset() as f32;
            quote! { (((self.#name - #offset) / #scale) + 0.5) as u32 }
        } else {
            quote! { self.#name as u32 }
        };
        let shift = (self.width - 8) as u32;
        let doc = format!(
            "`{name}`, or the J1939 status code the sender put in its place."
        );
        Some(quote! {
            #[doc = #doc]
            pub fn #checked(&self) -> Result<#ntype, SignalError> {
                match (#raw) >> #shift {
                    0xFE => Err(SignalError::Error),
                    0xFF => Err(SignalError::NotAvailable),
                    _ => Ok(self.#name),
                }
            }
        })
    }
}

impl<'a> MessageInfo<'a> {
    /// Build the info for `dbc.messages()[index]`, naming the generated
    /// type `ident`.
    fn at_index(
        dbc: &DBC,
        index: usize,
        ident: Ident,
        attrs: &'a [Attribute],
    ) -> Option<Self> {
        let message = dbc.messages().get(index)?;
        let id = message.message_id();
        let (id32, extended) = match *id {
            MessageId::Standard(id) => (id as u32, false),
            MessageId::Extended(id) => (id, true),
        };
        Some(Self {
            id: id32,
            extended,
            index,
            ident,
            attrs,
            cycle_time: Self::cycle_time(dbc, id),
            j1939: is_j1939(dbc, id),
        })
    }

    /// The `GenMsgCycleTime` attribute for one message, if it has one.
    fn cycle_time(dbc: &DBC, id: &MessageId) -> Option<usize> {
        for attr in dbc.attribute_values().iter() {
            use AttributeValuedForObjectType as AV;
            if let AV::MessageDefinitionAttributeValue(aid, Some(av)) =
                attr.attribute_value()
                && aid == id
                && attr.attribute_name() == "GenMsgCycleTime"
            {
                return Some(Self::attr_value(av));
            }
        }
        None
    }

    fn new(dbc: &DBC, field: &'a Field) -> Option<Self> {
        let stype = match &field.ty {
            Type::Path(v) => v,
            Type::Array(a) => match *a.elem {
                // TODO: validate that all signals match in ID range
                Type::Path(ref v) => v,
                _ => unimplemented!(),
            },
            _ => unimplemented!(),
        };
        let ident = &stype.path.segments[0].ident;
        let name = to_snake_case(&ident.to_string());

        for (index, message) in dbc.messages().iter().enumerate() {
            if to_snake_case(message.message_name()) == name {
                return Self::at_index(dbc, index, ident.clone(), &field.attrs);
            }
        }
        None
    }

    // TODO: revisit this to handle type conversion better; we
    // expect that the value fits in a usize for e.g. GenMsgCycleTime
    fn attr_value(v: &can_dbc::AttributeValue) -> usize {
        use can_dbc::AttributeValue as AV;
        match v {
            AV::AttributeValueU64(x) => *x as usize,
            AV::AttributeValueI64(x) => *x as usize,
            AV::AttributeValueF64(x) => *x as usize,
            AV::AttributeValueCharString(_) => 0usize, // TODO: parse as int?
        }
    }
}

/// The DBC marks the message as J1939: its `VFrameFormat`, or the file's
/// default for it, names `J1939PG`. A number is an index into the names the
/// `BA_DEF_` lists, which differ from file to file.
fn is_j1939(dbc: &DBC, id: &MessageId) -> bool {
    const NAME: &str = "VFrameFormat";
    let names = vframe_format_names(dbc);
    let is_j1939 = |v: &can_dbc::AttributeValue| {
        use can_dbc::AttributeValue as AV;
        let index = match v {
            AV::AttributeValueCharString(s) => return s == "J1939PG",
            AV::AttributeValueU64(x) => *x as usize,
            AV::AttributeValueI64(x) => *x as usize,
            AV::AttributeValueF64(x) => *x as usize,
        };
        names.get(index).is_some_and(|n| n == "J1939PG")
    };
    for attr in dbc.attribute_values().iter() {
        use AttributeValuedForObjectType as AV;
        if let AV::MessageDefinitionAttributeValue(aid, Some(av)) =
            attr.attribute_value()
            && aid == id
            && attr.attribute_name() == NAME
        {
            return is_j1939(av);
        }
    }
    dbc.attribute_defaults()
        .iter()
        .find(|d| d.attribute_name() == NAME)
        .is_some_and(|d| is_j1939(d.attribute_value()))
}

/// The enum names of the `VFrameFormat` message attribute, in order.
fn vframe_format_names(dbc: &DBC) -> Vec<String> {
    for def in dbc.attribute_definitions().iter() {
        // can_dbc keeps the definition as text: `"Name" ENUM "A","B"`.
        let can_dbc::AttributeDefinition::Message(text) = def else {
            continue;
        };
        let Some(rest) = text.trim().strip_prefix("\"VFrameFormat\"") else {
            continue;
        };
        let Some(list) = rest.trim().strip_prefix("ENUM") else {
            continue;
        };
        return list
            .split(',')
            .map(|n| n.trim().trim_matches('"').to_string())
            .collect();
    }
    vec![]
}

/// Read and parse a DBC file, applying the normalizations this crate needs.
fn load_dbc(dbc_file: &str) -> DBC {
    let contents = read(resolve_dbc_path(dbc_file)).expect("Could not read DBC");
    let contents = normalize_dbc(&String::from_utf8_lossy(&contents));
    match DBC::from_slice(contents.as_bytes()) {
        Ok(dbc) => dbc,
        Err(can_dbc::Error::Incomplete(dbc, _)) => {
            // TODO: emit an actual compiler warning
            eprintln!("Warning: DBC load incomplete; some data may be missing");
            dbc
        }
        Err(_) => {
            panic!("Unable to parse {dbc_file}");
        }
    }
}

/// A relative path is taken from the crate that uses the macro. Cargo runs
/// workspace members from the workspace root, so the working directory is not it.
fn resolve_dbc_path(dbc_file: &str) -> std::path::PathBuf {
    let path = std::path::Path::new(dbc_file);
    match std::env::var_os("CARGO_MANIFEST_DIR") {
        Some(dir) if path.is_relative() => std::path::Path::new(&dir).join(path),
        _ => path.to_path_buf(),
    }
}

/// A DBC message name as a Rust type name.
///
/// DBC names are already `[A-Za-z0-9_]`, so the only thing that cannot be a
/// Rust identifier is a leading digit. Prefix those rather than rename them,
/// so the type still reads as the message it came from.
fn message_ident(name: &str) -> Ident {
    let valid = match name.chars().next() {
        Some(c) if c.is_ascii_digit() => format!("_{name}"),
        _ => name.to_string(),
    };
    Ident::new(&valid, proc_macro2::Span::call_site())
}

impl<'a> DeriveData<'a> {
    /// Every message in the DBC, named as the DBC names it.
    ///
    /// The derive generates only what a struct field asks for. This is the
    /// other end: the DBC is the list, so nothing repeats it in Rust.
    fn all(path: std::path::PathBuf, dbc: DBC) -> Self {
        let mut messages: BTreeMap<String, MessageInfo<'_>> =
            Default::default();
        for (index, message) in dbc.messages().iter().enumerate() {
            let ident = message_ident(message.message_name());
            let key = ident.to_string();
            // A DBC with two messages of the same name would generate the
            // type twice and fail to compile. Keep the first and say so.
            if messages.contains_key(&key) {
                eprintln!(
                    "Warning: DBC has more than one message named {key}; \
                     generating the first only"
                );
                continue;
            }
            if let Some(info) = MessageInfo::at_index(&dbc, index, ident, &[]) {
                messages.insert(key, info);
            }
        }
        // `messages` borrows nothing from `dbc`, so moving it in is fine.
        Self {
            name: None,
            dbc,
            path,
            messages,
        }
    }

    fn from(input: &'a DeriveInput) -> Result<Self> {
        // load the DBC file
        let dbc_file = parse_attr(&input.attrs, "dbc_file")
            .expect("No DBC file specified");
        let dbc = load_dbc(&dbc_file);
        let path = resolve_dbc_path(&dbc_file);

        // Collect VAL_TABLE_ names so we can accept them as fields
        let val_table_names: std::collections::HashSet<String> = dbc
            .value_tables()
            .iter()
            .map(|vt| vt.value_table_name().clone())
            .collect();

        // gather all of the messages and associated attributes
        let mut messages: BTreeMap<String, MessageInfo<'_>> =
            Default::default();
        match &input.data {
            Data::Struct(data) => match &data.fields {
                Fields::Named(fields) => {
                    for field in &fields.named {
                        if let Some(info) = MessageInfo::new(&dbc, field) {
                            messages.insert(info.ident.to_string(), info);
                        } else if Self::field_type_name(field)
                            .map_or(false, |n| val_table_names.contains(&n))
                        {
                            // Field type matches a VAL_TABLE_ enum;
                            // skip it (the enum is generated separately)
                        } else {
                            return Err(syn::Error::new(
                                field.span(),
                                "Unknown message",
                            ));
                        }
                    }
                }
                Fields::Unnamed(_) | Fields::Unit => unimplemented!(),
            },
            _ => unimplemented!(),
        }

        Ok(Self {
            name: Some(&input.ident),
            dbc,
            path,
            messages,
        })
    }

    /// Extract the type name from a struct field (e.g. `foo: MyType` → "MyType")
    fn field_type_name(field: &Field) -> Option<String> {
        match &field.ty {
            Type::Path(v) => Some(v.path.segments[0].ident.to_string()),
            _ => None,
        }
    }

    fn build(self) -> TokenStream {
        let mut out = TokenStream::new();

        // Reading the DBC in the macro hides it from cargo. Including its
        // bytes makes the compiler track it, so a DBC edit rebuilds.
        let path = self.path.to_string_lossy();
        out.append_all(quote! {
            const _: &[u8] = include_bytes!(#path);
        });

        // The VERSION line of the DBC, as written.
        let version = self.dbc.version().0.as_str();
        out.append_all(match self.name {
            Some(name) => quote! {
                impl #name {
                    #[allow(dead_code)]
                    pub const DBC_VERSION: &'static str = #version;
                }
            },
            None => quote! {
                #[allow(dead_code)]
                pub const DBC_VERSION: &str = #version;
            },
        });

        // Generate enums from VAL_TABLE_ definitions
        let mut generated_enums = std::collections::HashSet::new();
        for vt in self.dbc.value_tables().iter() {
            let table_name = vt.value_table_name();
            if table_name.is_empty() || vt.value_descriptions().is_empty() {
                continue;
            }
            if !generated_enums.insert(table_name.clone()) {
                continue; // skip duplicates
            }
            out.append_all(Self::gen_enum(table_name, vt.value_descriptions()));
        }

        let mut any_checked = false;
        for (name, message) in self.messages.iter() {
            let m = self
                .dbc
                .messages()
                .get(message.index)
                .unwrap_or_else(|| panic!("Unknown message {name}"));

            let filter = SignalFilter::new(message);

            let mut signals: Vec<Ident> = vec![];
            let mut types: Vec<Ident> = vec![];
            let mut infos: Vec<SignalInfo> = vec![];
            for s in m.signals().iter() {
                if !filter.use_signal(to_snake_case(s.name())) {
                    continue;
                }

                let signal = SignalInfo::new(s, message);
                signals.push(signal.ident.clone());
                types.push(signal.ntype.clone());
                infos.push(signal);
            }

            let id = message.id;
            let extended = message.extended;

            let dlc = *m.message_size() as usize;
            let dlc8 = dlc as u8;
            let ident = &message.ident;

            // build signal decoders and encoders
            let mut decoders = TokenStream::new();
            let mut encoders = TokenStream::new();
            let mut checked = TokenStream::new();
            for info in infos.iter() {
                decoders.append_all(info.gen_decoder());
                encoders.append_all(info.gen_encoder());
                if message.j1939
                    && let Some(getter) = info.gen_checked()
                {
                    checked.append_all(getter);
                    any_checked = true;
                }
            }
            let cycle_time = if let Some(c) = message.cycle_time {
                quote! {
                    pub const CYCLE_TIME: usize = #c;
                }
            } else {
                quote! {}
            };

            out.append_all(quote! {
                #[allow(dead_code)]
                #[allow(non_snake_case)]
                #[allow(non_camel_case_types)]
                #[derive(Default)]
                pub struct #ident {
                    #(
                        pub #signals: #types
                    ),*
                }

                impl #ident {
                    pub const ID: u32 = #id;
                    pub const DLC: u8 = #dlc8;
                    pub const EXTENDED: bool = #extended;
                    #cycle_time

                    pub fn decode(&mut self, pdu: &[u8])
                                  -> bool {
                        if pdu.len() != #dlc {
                            return false
                        }
                        #decoders
                        true
                    }

                    pub fn encode(&mut self, pdu: &mut [u8])
                                  -> bool {
                        if pdu.len() != #dlc {
                            return false
                        }
                        #encoders
                        true
                    }

                    #checked
                }
            });
        }
        if any_checked {
            out.append_all(quote! {
                /// Why a J1939 signal holds a status code and not a value.
                #[allow(dead_code)]
                #[derive(Debug, Clone, Copy, PartialEq, Eq)]
                pub enum SignalError {
                    /// The sender has no value for the signal.
                    NotAvailable,
                    /// The sender reports an error for the signal.
                    Error,
                }

                impl core::fmt::Display for SignalError {
                    fn fmt(&self, f: &mut core::fmt::Formatter<'_>)
                           -> core::fmt::Result {
                        f.write_str(match self {
                            SignalError::NotAvailable => "signal not available",
                            SignalError::Error => "signal error indicator",
                        })
                    }
                }
            });
        }
        out
    }

    /// Generate a Rust enum from a DBC VAL_TABLE_ definition.
    ///
    /// Produces:
    /// - `#[repr(u8)]` enum with `Debug, Clone, Copy, PartialEq, Eq`
    /// - `TryFrom<u8>` impl
    /// - `From<Enum> for u8` impl
    /// - `Default` impl (variant with value 0, or lowest value)
    fn gen_enum(
        name: &str,
        descriptions: &[can_dbc::ValDescription],
    ) -> TokenStream {
        // Sort by numeric value for deterministic output
        let mut entries: Vec<(u8, String)> = descriptions
            .iter()
            .map(|vd| (*vd.a() as u8, vd.b().clone()))
            .collect();
        entries.sort_by_key(|(v, _)| *v);

        if entries.is_empty() {
            return TokenStream::new();
        }

        let enum_ident = Ident::new(name, proc_macro2::Span::call_site());

        let variant_idents: Vec<Ident> = entries
            .iter()
            .map(|(_, desc)| Ident::new(desc, proc_macro2::Span::call_site()))
            .collect();
        let variant_values: Vec<u8> = entries.iter().map(|(v, _)| *v).collect();

        // Default to variant with value 0 if it exists, otherwise
        // the first (lowest-valued) variant
        let default_ident = entries
            .iter()
            .find(|(v, _)| *v == 0)
            .map(|(_, desc)| desc.as_str())
            .unwrap_or(&entries[0].1);
        let default_ident =
            Ident::new(default_ident, proc_macro2::Span::call_site());

        let error_msg = format!("Invalid {} value", name);

        quote! {
            #[repr(u8)]
            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            #[allow(dead_code)]
            #[allow(non_camel_case_types)]
            pub enum #enum_ident {
                #(
                    #variant_idents = #variant_values
                ),*
            }

            impl core::convert::TryFrom<u8> for #enum_ident {
                type Error = &'static str;

                fn try_from(value: u8) -> Result<Self, Self::Error> {
                    match value {
                        #(
                            #variant_values => Ok(Self::#variant_idents),
                        )*
                        _ => Err(#error_msg),
                    }
                }
            }

            impl From<#enum_ident> for u8 {
                fn from(value: #enum_ident) -> u8 {
                    value as u8
                }
            }

            impl Default for #enum_ident {
                fn default() -> Self {
                    Self::#default_ident
                }
            }
        }
    }
}

/// Generate a type for **every** message and value table in a DBC file.
///
/// ```ignore
/// dbc_data::dbc_all!("dbcs/example_tool.dbc");
/// ```
///
/// The counterpart to `#[derive(DbcData)]`. The derive generates only the
/// messages a struct field names, which is what an embedded target wants.
/// This generates all of them, for when the DBC already *is* the list and
/// repeating it in Rust would be a second place to keep in step.
///
/// Each message becomes a `pub struct` named exactly as the DBC names it,
/// with the same `ID`, `DLC`, `EXTENDED`, `encode` and `decode` the derive
/// produces. Value tables become enums either way.
///
/// The path is resolved the same way `#[dbc_file = "..."]` resolves it:
/// relative to the manifest directory of the crate that uses the macro. Put
/// the call in its own module if you want the types scoped.
///
/// It also generates `DBC_VERSION`, the DBC's `VERSION` string, as a
/// constant in the same module. An edit to the DBC rebuilds the crate.
#[proc_macro]
pub fn dbc_all(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    let path = parse_macro_input!(input as syn::LitStr).value();
    DeriveData::all(resolve_dbc_path(&path), load_dbc(&path))
        .build()
        .into()
}

#[proc_macro_derive(DbcData, attributes(dbc_file, dbc_signals))]
pub fn dbc_data_derive(
    input: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    derive_data(&parse_macro_input!(input as DeriveInput))
        .unwrap_or_else(|err| err.to_compile_error())
        .into()
}

fn derive_data(input: &DeriveInput) -> Result<TokenStream> {
    Ok(DeriveData::from(input)?.build())
}

fn parse_attr(attrs: &[Attribute], name: &str) -> Option<String> {
    let attr = attrs
        .iter()
        .filter(|a| {
            a.path().segments.len() == 1 && a.path().segments[0].ident == name
        })
        .nth(0)?;

    let expr = match &attr.meta {
        Meta::NameValue(n) => Some(&n.value),
        _ => None,
    };

    match &expr {
        Some(Expr::Lit(e)) => match &e.lit {
            Lit::Str(s) => Some(s.value()),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dbc(text: &str) -> DBC {
        let text = normalize_dbc(text);
        match DBC::from_slice(text.as_bytes()) {
            Ok(dbc) | Err(can_dbc::Error::Incomplete(dbc, _)) => dbc,
            Err(e) => panic!("{e:?}"),
        }
    }

    const MESSAGES: &str = "VERSION \"\"\n\nNS_ :\n\nBS_:\n\nBU_: E\n\n\
        BO_ 2147483748 A: 1 E\n SG_ S : 0|8@1+ (1,0) [0|0] \"\" E\n\n\
        BO_ 2147483749 B: 1 E\n SG_ S : 0|8@1+ (1,0) [0|0] \"\" E\n\n";

    fn ext(id: u32) -> MessageId {
        MessageId::Extended(id & 0x1FFF_FFFF)
    }

    #[test]
    fn an_index_is_read_against_this_files_names() {
        // Index 3 is J1939PG in one file and StandardFD in another.
        let fd = dbc(&format!(
            "{MESSAGES}BA_DEF_ BO_ \"VFrameFormat\" ENUM \"Standard\",\"Extended\",\"Mixed\",\"StandardFD\";\n\
             BA_DEF_DEF_ \"VFrameFormat\" \"Standard\";\n\
             BA_ \"VFrameFormat\" BO_ 2147483748 3;\n"
        ));
        assert!(!is_j1939(&fd, &ext(2147483748)));
        assert!(!is_j1939(&fd, &ext(2147483749)));

        let j1939 = dbc(&format!(
            "{MESSAGES}BA_DEF_ BO_ \"VFrameFormat\" ENUM \"StandardCAN\",\"ExtendedCAN\",\"reserved\",\"J1939PG\";\n\
             BA_DEF_DEF_ \"VFrameFormat\" \"StandardCAN\";\n\
             BA_ \"VFrameFormat\" BO_ 2147483748 3;\n"
        ));
        assert!(is_j1939(&j1939, &ext(2147483748)));
        assert!(!is_j1939(&j1939, &ext(2147483749)));
    }

    #[test]
    fn a_dbc_without_the_attribute_is_not_j1939() {
        assert!(!is_j1939(&dbc(MESSAGES), &ext(2147483748)));
    }
}
