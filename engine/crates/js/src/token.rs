//! Tokens produced by the lexer. Tokens are transient: the parser holds one
//! at a time and never stores them.

use crate::atom::{Atom, atoms};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum TokenKind {
    Eof,
    /// A lexical error; the message is held by the lexer.
    Error,

    // Punctuators.
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Dot,
    Ellipsis,
    Semi,
    Comma,
    Lt,
    Gt,
    LtEq,
    GtEq,
    EqEq,
    NotEq,
    EqEqEq,
    NotEqEq,
    Plus,
    Minus,
    Star,
    Percent,
    StarStar,
    PlusPlus,
    MinusMinus,
    Shl,
    Shr,
    UShr,
    Amp,
    Pipe,
    Caret,
    Bang,
    Tilde,
    AmpAmp,
    PipePipe,
    QuestionQuestion,
    Question,
    QuestionDot,
    Colon,
    Eq,
    PlusEq,
    MinusEq,
    StarEq,
    PercentEq,
    StarStarEq,
    ShlEq,
    ShrEq,
    UShrEq,
    AmpEq,
    PipeEq,
    CaretEq,
    AmpAmpEq,
    PipePipeEq,
    QuestionQuestionEq,
    Arrow,
    Slash,
    SlashEq,

    // Names and literals.
    /// Any identifier that is not an always-reserved word, including the
    /// contextual ones (`let`, `yield`, `await`, `async`, `of`, ...).
    Ident,
    /// A reserved word spelled with a Unicode escape: usable as a property
    /// name only.
    EscapedKeyword,
    PrivateName,
    Number,
    BigInt,
    String,
    /// `` `text` ``
    NoSubstTemplate,
    /// `` `text${ ``
    TemplateHead,
    /// `}text${`
    TemplateMiddle,
    /// `` }text` ``
    TemplateTail,
    Regex,

    // Reserved words, in the order of the well-known atoms.
    Break,
    Case,
    Catch,
    Class,
    Const,
    Continue,
    Debugger,
    Default,
    Delete,
    Do,
    Else,
    Enum,
    Export,
    Extends,
    False,
    Finally,
    For,
    Function,
    If,
    Import,
    In,
    Instanceof,
    New,
    Null,
    Return,
    Super,
    Switch,
    This,
    Throw,
    True,
    Try,
    Typeof,
    Var,
    Void,
    While,
    With,
}

/// Token kind of each reserved word, indexed by its atom index.
pub(crate) const KEYWORD_KINDS: [TokenKind; crate::atom::KEYWORD_COUNT as usize] = [
    TokenKind::Break,
    TokenKind::Case,
    TokenKind::Catch,
    TokenKind::Class,
    TokenKind::Const,
    TokenKind::Continue,
    TokenKind::Debugger,
    TokenKind::Default,
    TokenKind::Delete,
    TokenKind::Do,
    TokenKind::Else,
    TokenKind::Enum,
    TokenKind::Export,
    TokenKind::Extends,
    TokenKind::False,
    TokenKind::Finally,
    TokenKind::For,
    TokenKind::Function,
    TokenKind::If,
    TokenKind::Import,
    TokenKind::In,
    TokenKind::Instanceof,
    TokenKind::New,
    TokenKind::Null,
    TokenKind::Return,
    TokenKind::Super,
    TokenKind::Switch,
    TokenKind::This,
    TokenKind::Throw,
    TokenKind::True,
    TokenKind::Try,
    TokenKind::Typeof,
    TokenKind::Var,
    TokenKind::Void,
    TokenKind::While,
    TokenKind::With,
];

impl TokenKind {
    /// A reserved-word token (`if`, `class`, `null`, ...).
    #[inline]
    pub(crate) fn is_keyword(self) -> bool {
        self as u8 >= TokenKind::Break as u8
    }

    /// Any token that is an IdentifierName: identifiers, reserved words, and
    /// reserved words written with escapes.
    #[inline]
    pub(crate) fn is_identifier_name(self) -> bool {
        self == TokenKind::Ident || self == TokenKind::EscapedKeyword || self.is_keyword()
    }

    /// An assignment operator, `=` included.
    #[inline]
    pub(crate) fn is_assign_op(self) -> bool {
        (self as u8 >= TokenKind::Eq as u8 && self as u8 <= TokenKind::QuestionQuestionEq as u8)
            || self == TokenKind::SlashEq
    }

    /// Can this token begin an expression? Used after `yield`.
    pub(crate) fn starts_expression(self) -> bool {
        use TokenKind::*;
        matches!(
            self,
            Ident
                | EscapedKeyword
                | PrivateName
                | Number
                | BigInt
                | String
                | NoSubstTemplate
                | TemplateHead
                | Regex
                | LParen
                | LBracket
                | LBrace
                | Function
                | Class
                | New
                | This
                | Super
                | Null
                | True
                | False
                | Slash
                | SlashEq
                | Plus
                | Minus
                | Bang
                | Tilde
                | PlusPlus
                | MinusMinus
                | Typeof
                | Void
                | Delete
                | Import
        )
    }

    /// Text for error messages.
    pub(crate) fn describe(self) -> &'static str {
        use TokenKind::*;
        match self {
            Eof => "end of input",
            Error => "invalid token",
            LBrace => "'{'",
            RBrace => "'}'",
            LParen => "'('",
            RParen => "')'",
            LBracket => "'['",
            RBracket => "']'",
            Dot => "'.'",
            Ellipsis => "'...'",
            Semi => "';'",
            Comma => "','",
            Lt => "'<'",
            Gt => "'>'",
            LtEq => "'<='",
            GtEq => "'>='",
            EqEq => "'=='",
            NotEq => "'!='",
            EqEqEq => "'==='",
            NotEqEq => "'!=='",
            Plus => "'+'",
            Minus => "'-'",
            Star => "'*'",
            Percent => "'%'",
            StarStar => "'**'",
            PlusPlus => "'++'",
            MinusMinus => "'--'",
            Shl => "'<<'",
            Shr => "'>>'",
            UShr => "'>>>'",
            Amp => "'&'",
            Pipe => "'|'",
            Caret => "'^'",
            Bang => "'!'",
            Tilde => "'~'",
            AmpAmp => "'&&'",
            PipePipe => "'||'",
            QuestionQuestion => "'??'",
            Question => "'?'",
            QuestionDot => "'?.'",
            Colon => "':'",
            Eq => "'='",
            PlusEq => "'+='",
            MinusEq => "'-='",
            StarEq => "'*='",
            PercentEq => "'%='",
            StarStarEq => "'**='",
            ShlEq => "'<<='",
            ShrEq => "'>>='",
            UShrEq => "'>>>='",
            AmpEq => "'&='",
            PipeEq => "'|='",
            CaretEq => "'^='",
            AmpAmpEq => "'&&='",
            PipePipeEq => "'||='",
            QuestionQuestionEq => "'??='",
            Arrow => "'=>'",
            Slash => "'/'",
            SlashEq => "'/='",
            Ident => "identifier",
            EscapedKeyword => "escaped keyword",
            PrivateName => "private name",
            Number => "number",
            BigInt => "bigint",
            String => "string",
            NoSubstTemplate | TemplateHead | TemplateMiddle | TemplateTail => "template",
            Regex => "regular expression",
            Break => "'break'",
            Case => "'case'",
            Catch => "'catch'",
            Class => "'class'",
            Const => "'const'",
            Continue => "'continue'",
            Debugger => "'debugger'",
            Default => "'default'",
            Delete => "'delete'",
            Do => "'do'",
            Else => "'else'",
            Enum => "'enum'",
            Export => "'export'",
            Extends => "'extends'",
            False => "'false'",
            Finally => "'finally'",
            For => "'for'",
            Function => "'function'",
            If => "'if'",
            Import => "'import'",
            In => "'in'",
            Instanceof => "'instanceof'",
            New => "'new'",
            Null => "'null'",
            Return => "'return'",
            Super => "'super'",
            Switch => "'switch'",
            This => "'this'",
            Throw => "'throw'",
            True => "'true'",
            Try => "'try'",
            Typeof => "'typeof'",
            Var => "'var'",
            Void => "'void'",
            While => "'while'",
            With => "'with'",
        }
    }
}

/// A line terminator separates this token from the previous one.
pub(crate) const TF_NEWLINE_BEFORE: u8 = 1;
/// An identifier or reserved word written with a Unicode escape.
pub(crate) const TF_ESCAPED: u8 = 2;
/// A legacy octal or `08`-style number, or a string with a legacy octal
/// escape or `\8` / `\9`: an error in strict code.
pub(crate) const TF_LEGACY_OCTAL: u8 = 4;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Token {
    pub kind: TokenKind,
    pub flags: u8,
    pub start: u32,
    pub end: u32,
    /// Identifier name, reserved word, private name (without `#`), string
    /// value, BigInt digits, template raw text, or regular expression body.
    pub atom: Atom,
    /// Template cooked text (`None` after an invalid escape), or regular
    /// expression flags.
    pub atom2: Option<Atom>,
    /// Value of a `Number` token.
    pub num: f64,
}

impl Token {
    pub(crate) fn new(kind: TokenKind, start: u32, end: u32) -> Token {
        Token {
            kind,
            flags: 0,
            start,
            end,
            atom: atoms::EMPTY,
            atom2: None,
            num: 0.0,
        }
    }

    #[inline]
    pub(crate) fn newline_before(&self) -> bool {
        self.flags & TF_NEWLINE_BEFORE != 0
    }

    #[inline]
    pub(crate) fn escaped(&self) -> bool {
        self.flags & TF_ESCAPED != 0
    }

    #[inline]
    pub(crate) fn legacy_octal(&self) -> bool {
        self.flags & TF_LEGACY_OCTAL != 0
    }
}
