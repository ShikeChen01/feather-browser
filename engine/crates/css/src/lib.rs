//! # `feather-css`
//!
//! Standards-compliant, memory-compact CSS frontend for the Feather browser engine:
//!
//! - **CSS Syntax Module Level 3**: input preprocessing, byte-stream encoding detection,
//!   full tokenizer (escapes, original numeric representations, `unicode-range`,
//!   `bad-string`/`bad-url`), and all generic parser entry points.
//! - **`An+B` microsyntax** (CSS Syntax Level 3 §6).
//! - **Selectors Level 4** parsing, forgiving selector lists, relative selectors, and specificity.
//! - **CSS Color** parsing and serialization (Level 3, 4, and Level 5 `device-cmyk`/`light-dark`).
//!
//! Trees are stored in a flat [`CssArena`] with interned [`StrId`] strings and `Copy`
//! [`Token`] / [`ComponentValue`] nodes; no input can panic or overflow the stack.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod an_plus_b;
pub mod arena;
pub mod color;
pub mod encoding;
pub mod parser;
pub mod selector;
pub mod tokenizer;

pub use an_plus_b::{AnPlusB, parse_an_plus_b, parse_an_plus_b_prefix};
pub use arena::{CssArena, CvRange, NumId, NumericValue, StrId, StringPool};
pub use color::{Color, PredefinedColorSpace, parse_color, parse_color_from_values};
pub use encoding::{Encoding, decode_stylesheet_bytes};
pub use parser::{
    AtRule, BlockContents, BlockItem, BlockKind, CommaSeparatedComponentValues, ComponentValue,
    ComponentValueList, Declaration, DeclarationItem, DeclarationList, DecodedStylesheet,
    MAX_NESTING_DEPTH, ParseError, Parsed, QualifiedRule, Rule, RuleItem, RuleList, Stylesheet,
    parse_block_contents, parse_comma_separated_component_values, parse_component_value,
    parse_component_value_list, parse_declaration, parse_declaration_list, parse_rule,
    parse_rule_list, parse_stylesheet, parse_stylesheet_bytes,
};
pub use selector::{
    AttributeMatcher, AttributeOp, AttributeSelector, CaseSensitivity, Combinator, ComplexSelector,
    CompoundSelector, MAX_SELECTOR_DEPTH, NamespacePrefix, PseudoClass, PseudoElement,
    PseudoElementSegment, RelativeSelector, RelativeSelectorList, SelectorList, SelectorParseError,
    Specificity, SubclassSelector, TypeSelector, parse_forgiving_relative_selector_list,
    parse_forgiving_selector_list, parse_relative_selector_list, parse_selector_list,
    parse_selector_list_from_values,
};
pub use tokenizer::{Token, TokenStream, Tokenizer, preprocess, tokenize, tokenize_with_options};
