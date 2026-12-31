//! A parsed expression.

/// A node of an `Expression`: its place in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExprId(pub(crate) usize);

/// An expression: its nodes in one list, which refer to each other by their
/// places in it. So one is dropped without recursion, and how deep an
/// evaluation recurses is what `MAX_DEPTH` bounds: operators of one
/// precedence, a path's steps and minus signs in a row are each a list, not
/// one inside another.
#[derive(Debug)]
pub struct Expression {
    pub(crate) nodes: Vec<Expr>,
    /// What is known of each of `nodes`, at the same place.
    pub(crate) facts: Vec<Facts>,
    pub(crate) root: ExprId,
    pub(crate) names: Vec<NameTest>,
    pub(crate) may_fail: bool,
    pub(crate) simplified: bool,
}

impl Expression {
    /// The whole expression.
    pub fn root(&self) -> ExprId {
        self.root
    }

    pub fn get(&self, id: ExprId) -> &Expr {
        &self.nodes[id.0]
    }

    /// What `id` evaluates to: XPath 1.0 has no variables here, so an
    /// expression's type is known from its text.
    pub fn type_of(&self, id: ExprId) -> Type {
        self.facts[id.0].ty
    }

    /// The names it tests for, in the order of its text: `NodeTest::Name`'s
    /// places in this list.
    pub fn names(&self) -> &[NameTest] {
        &self.names
    }

    /// Whether evaluating it may meet something that isn't nodes where only
    /// nodes will do (`count(1)`, `1 | 2`): an error, but only once that
    /// part is evaluated, so stopping early would hide it.
    pub fn may_fail(&self) -> bool {
        self.may_fail
    }

    /// Whether it was simplified (`parse`), or left as written
    /// (`parse_unsimplified`).
    pub fn is_simplified(&self) -> bool {
        self.simplified
    }
}

/// What is known of an expression before it is evaluated.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Facts {
    pub(crate) ty: Type,
    /// Whether it asks for the context position, or size.
    pub(crate) position: bool,
    pub(crate) size: bool,
}

/// XPath's four types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Type {
    Nodes,
    Number,
    String,
    Boolean,
}

#[derive(Debug)]
pub enum Expr {
    /// `a or b or c`, the first that is true ending it.
    Or(Vec<ExprId>),
    And(Vec<ExprId>),
    /// Comparisons, the leftmost first: `a = b < c` is parsed to more than
    /// one, `(a = b) = c` to one of two.
    Compare(ExprId, Vec<(Comparison, ExprId)>),
    /// The same of numbers: `a * b + c` is one of two, `a + b * c` has
    /// another inside.
    Arithmetic(ExprId, Vec<(Arithmetic, ExprId)>),
    /// Minus signs in a row: `twice` if they are an even number, which still
    /// makes a number of what isn't.
    Negate {
        operand: ExprId,
        twice: bool,
    },
    Union(Vec<ExprId>),
    Number(f64),
    /// A string, and a variable: the DOM's API gives them no values, and
    /// each is an empty string in Blink and WebKit.
    Literal(Box<str>),
    Call(Function, Vec<ExprId>),
    /// `primary[predicate]`: positions are counted in document order.
    Filter {
        primary: ExprId,
        predicates: Vec<Predicate>,
    },
    Path {
        start: Start,
        steps: Vec<Step>,
    },
}

/// Where a path starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// The context node.
    Context,
    /// The root of its tree (`/`).
    Root,
    /// The nodes of an expression (`id('a')/b`).
    Nodes(ExprId),
}

#[derive(Debug)]
pub struct Step {
    pub axis: Axis,
    pub test: NodeTest,
    pub predicates: Vec<Predicate>,
    /// How many of `predicates`, from the first, can be asked of each node
    /// as it is walked to: none of them needs to know how many nodes there
    /// are (Blink's `NodeTest::MergedPredicates`). Each counts positions
    /// among the nodes that the ones before it let through.
    pub while_walking: usize,
}

impl Step {
    /// `//`'s own step: every node, `self::node()` first.
    pub(crate) fn descendant_or_self() -> Self {
        Self::plain(Axis::DescendantOrSelf, NodeTest::Any)
    }

    pub(crate) fn plain(axis: Axis, test: NodeTest) -> Self {
        Self {
            axis,
            test,
            predicates: Vec::new(),
            while_walking: 0,
        }
    }

    /// Appended to `steps`, simplified (Blink's `LocationPath::AppendStep`):
    /// `//x`, which is `descendant-or-self::node()/child::x`, becomes
    /// `descendant::x` unless a predicate counts, whose positions are among
    /// one parent's children.
    pub(crate) fn append_to(mut self, steps: &mut Vec<Self>) {
        if self.axis == Axis::Child
            && !self.predicates.iter().any(|p| p.position || p.size)
            && steps.last().is_some_and(|last| {
                last.axis == Axis::DescendantOrSelf
                    && last.test == NodeTest::Any
                    && last.predicates.is_empty()
            })
        {
            steps.pop();
            self.axis = Axis::Descendant;
        }
        self.while_walking = self.predicates.iter().take_while(|p| !p.size).count();
        steps.push(self);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Ancestor,
    AncestorOrSelf,
    Attribute,
    Child,
    Descendant,
    DescendantOrSelf,
    Following,
    FollowingSibling,
    Namespace,
    Parent,
    Preceding,
    PrecedingSibling,
    SelfAxis,
}

impl Axis {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "ancestor" => Self::Ancestor,
            "ancestor-or-self" => Self::AncestorOrSelf,
            "attribute" => Self::Attribute,
            "child" => Self::Child,
            "descendant" => Self::Descendant,
            "descendant-or-self" => Self::DescendantOrSelf,
            "following" => Self::Following,
            "following-sibling" => Self::FollowingSibling,
            "namespace" => Self::Namespace,
            "parent" => Self::Parent,
            "preceding" => Self::Preceding,
            "preceding-sibling" => Self::PrecedingSibling,
            "self" => Self::SelfAxis,
            _ => return None,
        })
    }

    /// Whether its nodes come in reverse document order, from the nearest.
    pub fn is_reverse(self) -> bool {
        matches!(
            self,
            Self::Ancestor | Self::AncestorOrSelf | Self::Preceding | Self::PrecedingSibling
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeTest {
    /// `node()`.
    Any,
    Text,
    Comment,
    /// `processing-instruction()`, of a target if it has one.
    ProcessingInstruction(Option<Box<str>>),
    /// `*`: an element, an attribute on the attribute axis.
    Principal,
    /// A name or `prefix:*`: the one at this place of `Expression::names`.
    Name(usize),
}

/// A name as written: what namespace a prefix is, and what a name without
/// one matches, is its user's to say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameTest {
    pub prefix: Option<Box<str>>,
    /// None for `prefix:*`.
    pub local: Option<Box<str>>,
}

#[derive(Debug)]
pub struct Predicate {
    pub expr: ExprId,
    pub test: PredicateTest,
    /// Whether it depends on the position: a number is compared with it.
    pub position: bool,
    /// Whether it depends on how many nodes there are (`last()`).
    pub size: bool,
}

/// How a predicate's value decides.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PredicateTest {
    /// A number in the text (`[1]`): the one node at that position.
    At(f64),
    /// Another number: `position()` is it.
    Position,
    Truth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Comparison {
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

impl Comparison {
    /// The comparison of two numbers.
    pub fn of(self, left: f64, right: f64) -> bool {
        match self {
            Self::Equal => left == right,
            Self::NotEqual => left != right,
            Self::Less => left < right,
            Self::LessOrEqual => left <= right,
            Self::Greater => left > right,
            Self::GreaterOrEqual => left >= right,
        }
    }

    /// The same with its sides changed: `a < b` is `b > a`.
    pub fn swapped(self) -> Self {
        match self {
            Self::Less => Self::Greater,
            Self::LessOrEqual => Self::GreaterOrEqual,
            Self::Greater => Self::Less,
            Self::GreaterOrEqual => Self::LessOrEqual,
            same => same,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arithmetic {
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
}

impl Arithmetic {
    pub fn of(self, left: f64, right: f64) -> f64 {
        match self {
            Self::Add => left + right,
            Self::Subtract => left - right,
            Self::Multiply => left * right,
            Self::Divide => left / right,
            // With the left one's sign, as XPath's `mod`.
            Self::Remainder => left % right,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Function {
    Boolean,
    Ceiling,
    Concat,
    Contains,
    Count,
    False,
    Floor,
    Id,
    Lang,
    Last,
    LocalName,
    Name,
    NamespaceUri,
    NormalizeSpace,
    Not,
    Number,
    Position,
    Round,
    StartsWith,
    String,
    StringLength,
    Substring,
    SubstringAfter,
    SubstringBefore,
    Sum,
    Translate,
    True,
}

impl Function {
    /// The function `name` called with `arguments` of them, if there is one
    /// that takes that many.
    pub(crate) fn find(name: &str, arguments: usize) -> Option<Self> {
        let (function, takes) = match name {
            "boolean" => (Self::Boolean, 1..=1),
            "ceiling" => (Self::Ceiling, 1..=1),
            "concat" => (Self::Concat, 2..=usize::MAX),
            "contains" => (Self::Contains, 2..=2),
            "count" => (Self::Count, 1..=1),
            "false" => (Self::False, 0..=0),
            "floor" => (Self::Floor, 1..=1),
            "id" => (Self::Id, 1..=1),
            "lang" => (Self::Lang, 1..=1),
            "last" => (Self::Last, 0..=0),
            "local-name" => (Self::LocalName, 0..=1),
            "name" => (Self::Name, 0..=1),
            "namespace-uri" => (Self::NamespaceUri, 0..=1),
            "normalize-space" => (Self::NormalizeSpace, 0..=1),
            "not" => (Self::Not, 1..=1),
            "number" => (Self::Number, 0..=1),
            "position" => (Self::Position, 0..=0),
            "round" => (Self::Round, 1..=1),
            "starts-with" => (Self::StartsWith, 2..=2),
            "string" => (Self::String, 0..=1),
            "string-length" => (Self::StringLength, 0..=1),
            "substring" => (Self::Substring, 2..=3),
            "substring-after" => (Self::SubstringAfter, 2..=2),
            "substring-before" => (Self::SubstringBefore, 2..=2),
            "sum" => (Self::Sum, 1..=1),
            "translate" => (Self::Translate, 3..=3),
            "true" => (Self::True, 0..=0),
            _ => return None,
        };
        takes.contains(&arguments).then_some(function)
    }

    pub(crate) fn result(self) -> Type {
        match self {
            Self::Id => Type::Nodes,
            Self::Boolean
            | Self::Contains
            | Self::False
            | Self::Lang
            | Self::Not
            | Self::StartsWith
            | Self::True => Type::Boolean,
            Self::Ceiling
            | Self::Count
            | Self::Floor
            | Self::Last
            | Self::Number
            | Self::Position
            | Self::Round
            | Self::StringLength
            | Self::Sum => Type::Number,
            Self::Concat
            | Self::LocalName
            | Self::Name
            | Self::NamespaceUri
            | Self::NormalizeSpace
            | Self::String
            | Self::Substring
            | Self::SubstringAfter
            | Self::SubstringBefore
            | Self::Translate => Type::String,
        }
    }
}
