//! The grammar (Blink's `xpath_grammar.y`): recursive descent, an
//! expression's operators by their precedences with a stack of their own, so
//! that only what is inside brackets recurses.

use crate::expression::{
    Arithmetic, Axis, Comparison, Expr, ExprId, Expression, Facts, Function, NameTest, NodeTest,
    Predicate, PredicateTest, Start, Step, Type,
};
use crate::lexer::{Operator, Token, tokens};

/// How many parentheses, brackets and functions' arguments may be inside one
/// another. The spec has no limit, and Blink none of its own: a page can end
/// its renderer with 100,000 of them, by the stack. 1,000 is far past what
/// is written, and what evaluating it takes fits a main thread's stack.
pub const MAX_DEPTH: usize = 1000;

/// A string that isn't an expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyntaxError;

impl Expression {
    /// `source` parsed and simplified.
    pub fn parse(source: &str) -> Result<Self, SyntaxError> {
        Self::parse_as(source, true)
    }

    /// `source` as it is written: what a debug build checks the simplified
    /// one against.
    pub fn parse_unsimplified(source: &str) -> Result<Self, SyntaxError> {
        Self::parse_as(source, false)
    }

    fn parse_as(source: &str, simplified: bool) -> Result<Self, SyntaxError> {
        let mut parser = Parser {
            tokens: tokens(source)?.into_iter().peekable(),
            depth: 0,
            built: Self {
                nodes: Vec::new(),
                facts: Vec::new(),
                root: ExprId(0),
                names: Vec::new(),
                may_fail: false,
                simplified,
            },
        };
        let root = parser.expression()?;
        if parser.tokens.next().is_some() {
            return Err(SyntaxError);
        }
        parser.built.root = root;
        Ok(parser.built)
    }

    /// `expr` added to the list, its operands there already.
    fn add(&mut self, expr: Expr) -> ExprId {
        let facts = self.facts_of(&expr);
        let id = ExprId(self.nodes.len());
        self.nodes.push(expr);
        self.facts.push(facts);
        id
    }

    fn facts_of(&mut self, expr: &Expr) -> Facts {
        let (ty, operands, nodes): (Type, &[ExprId], &[ExprId]) = match expr {
            Expr::Or(operands) | Expr::And(operands) => (Type::Boolean, operands, &[]),
            Expr::Union(operands) => (Type::Nodes, operands, operands),
            Expr::Number(_) => (Type::Number, &[], &[]),
            Expr::Literal(_) => (Type::String, &[], &[]),
            Expr::Call(function, arguments) => {
                let mut facts = self.join(function.result(), arguments);
                facts.position |= *function == Function::Position;
                facts.size |= *function == Function::Last;
                if *function == Function::Count {
                    self.need_nodes(arguments);
                }
                return facts;
            }
            Expr::Negate { operand, .. } => {
                return self.join(Type::Number, &[*operand]);
            }
            // The first of a chain, which grows with `extend`.
            Expr::Compare(first, _) => return self.join(Type::Boolean, &[*first]),
            Expr::Arithmetic(first, _) => return self.join(Type::Number, &[*first]),
            // Its predicates, and a path's, have positions of their own.
            Expr::Filter { primary, .. } => {
                self.need_nodes(&[*primary]);
                return self.join(Type::Nodes, &[*primary]);
            }
            Expr::Path { start, .. } => {
                let Start::Nodes(primary) = start else {
                    return self.join(Type::Nodes, &[]);
                };
                self.need_nodes(&[*primary]);
                return self.join(Type::Nodes, &[*primary]);
            }
        };
        self.need_nodes(nodes);
        self.join(ty, operands)
    }

    /// The facts of an expression of type `ty` that asks what any of
    /// `operands` does.
    fn join(&self, ty: Type, operands: &[ExprId]) -> Facts {
        let any = |asks: fn(&Facts) -> bool| operands.iter().any(|id| asks(&self.facts[id.0]));
        Facts {
            ty,
            position: any(|facts| facts.position),
            size: any(|facts| facts.size),
        }
    }

    fn need_nodes(&mut self, operands: &[ExprId]) {
        self.may_fail |= operands.iter().any(|&id| self.type_of(id) != Type::Nodes);
    }

    /// `left operator right`: `left` with one more operand if it is a list
    /// of such operators, whose leftmost goes first either way.
    fn binary(&mut self, left: ExprId, operator: Operator, right: ExprId) -> ExprId {
        match (&mut self.nodes[left.0], operator) {
            (Expr::Or(operands), Operator::Or)
            | (Expr::And(operands), Operator::And)
            | (Expr::Union(operands), Operator::Union) => operands.push(right),
            (Expr::Compare(_, rest), Operator::Compare(comparison)) => {
                rest.push((comparison, right));
            }
            (Expr::Arithmetic(_, rest), Operator::Arithmetic(arithmetic)) => {
                rest.push((arithmetic, right));
            }
            _ => {
                return match operator {
                    Operator::Or => self.add(Expr::Or(vec![left, right])),
                    Operator::And => self.add(Expr::And(vec![left, right])),
                    Operator::Union => self.add(Expr::Union(vec![left, right])),
                    Operator::Compare(comparison) => {
                        let chain = self.add(Expr::Compare(left, vec![(comparison, right)]));
                        self.extend(chain, right);
                        chain
                    }
                    Operator::Arithmetic(arithmetic) => {
                        let chain = self.add(Expr::Arithmetic(left, vec![(arithmetic, right)]));
                        self.extend(chain, right);
                        chain
                    }
                };
            }
        }
        self.extend(left, right);
        if operator == Operator::Union {
            self.need_nodes(&[right]);
        }
        left
    }

    /// `chain` asks what `operand`, one of its operands, does.
    fn extend(&mut self, chain: ExprId, operand: ExprId) {
        let operand = self.facts[operand.0];
        let facts = &mut self.facts[chain.0];
        facts.position |= operand.position;
        facts.size |= operand.size;
    }
}

struct Parser<'a> {
    tokens: std::iter::Peekable<std::vec::IntoIter<Token<'a>>>,
    /// How many brackets are open.
    depth: usize,
    built: Expression,
}

/// An operator whose right operand isn't read whole yet.
#[derive(Clone, Copy)]
enum Waiting {
    Binary(Operator),
    /// Minus signs in a row: whether they are an even number.
    Minus {
        twice: bool,
    },
}

impl Waiting {
    /// How tightly it binds.
    fn precedence(self) -> u8 {
        match self {
            Self::Binary(Operator::Or) => 1,
            Self::Binary(Operator::And) => 2,
            Self::Binary(Operator::Compare(Comparison::Equal | Comparison::NotEqual)) => 3,
            Self::Binary(Operator::Compare(_)) => 4,
            Self::Binary(Operator::Arithmetic(Arithmetic::Add | Arithmetic::Subtract)) => 5,
            Self::Binary(Operator::Arithmetic(_)) => 6,
            Self::Minus { .. } => 7,
            Self::Binary(Operator::Union) => 8,
        }
    }
}

impl<'a> Parser<'a> {
    fn eat(&mut self, token: Token<'_>) -> bool {
        self.tokens.next_if(|next| *next == token).is_some()
    }

    fn expect(&mut self, token: Token<'_>) -> Result<(), SyntaxError> {
        if self.eat(token) {
            Ok(())
        } else {
            Err(SyntaxError)
        }
    }

    /// `OrExpr` and what it is made of, up to what can't go on with it.
    fn expression(&mut self) -> Result<ExprId, SyntaxError> {
        const MINUS: Token<'static> = Token::Operator(Operator::Arithmetic(Arithmetic::Subtract));
        let mut waiting: Vec<Waiting> = Vec::new();
        let mut operands: Vec<ExprId> = Vec::new();
        loop {
            if self.tokens.peek() == Some(&MINUS) {
                // `UnionExpr` is of paths: `a | -b` isn't one.
                if let Some(Waiting::Binary(Operator::Union)) = waiting.last() {
                    return Err(SyntaxError);
                }
                let mut twice = true;
                while self.eat(MINUS) {
                    twice = !twice;
                }
                waiting.push(Waiting::Minus { twice });
            }
            let mut operand = self.path_expression()?;
            let operator = self
                .tokens
                .next_if(|next| matches!(next, Token::Operator(_)));
            let next = match operator {
                Some(Token::Operator(operator)) => Some(Waiting::Binary(operator)),
                _ => None,
            };
            // Those that bind it tighter than the next one does, or as
            // tightly: every one is left associative.
            while let Some(top) =
                waiting.pop_if(|top| next.is_none_or(|next| top.precedence() >= next.precedence()))
            {
                operand = match top {
                    Waiting::Minus { twice } => self.built.add(Expr::Negate { operand, twice }),
                    Waiting::Binary(operator) => {
                        let left = operands.pop().expect("a left operand of each operator");
                        self.built.binary(left, operator, operand)
                    }
                };
            }
            let Some(next) = next else {
                return Ok(operand);
            };
            operands.push(operand);
            waiting.push(next);
        }
    }

    /// An expression inside brackets, one level deeper.
    fn inner_expression(&mut self) -> Result<ExprId, SyntaxError> {
        if self.depth == MAX_DEPTH {
            return Err(SyntaxError);
        }
        #[expect(clippy::arithmetic_side_effects, reason = "depth < MAX_DEPTH")]
        {
            self.depth += 1;
        }
        let expression = self.expression();
        #[expect(clippy::arithmetic_side_effects, reason = "it was added above")]
        {
            self.depth -= 1;
        }
        expression
    }

    /// `PathExpr`: a path, or a primary expression that may go on with one.
    fn path_expression(&mut self) -> Result<ExprId, SyntaxError> {
        let mut steps = Vec::new();
        let start = if self.eat(Token::Slash) {
            if self.at_step() {
                self.steps(&mut steps)?;
            }
            Start::Root
        } else if self.eat(Token::SlashSlash) {
            steps.push(Step::descendant_or_self());
            self.steps(&mut steps)?;
            Start::Root
        } else if self.at_step() {
            self.steps(&mut steps)?;
            Start::Context
        } else {
            let primary = self.filter_expression()?;
            if self.eat(Token::SlashSlash) {
                steps.push(Step::descendant_or_self());
            } else if !self.eat(Token::Slash) {
                return Ok(primary);
            }
            self.steps(&mut steps)?;
            Start::Nodes(primary)
        };
        Ok(self.built.add(Expr::Path { start, steps }))
    }

    /// Whether a step is next.
    fn at_step(&mut self) -> bool {
        match self.tokens.peek() {
            Some(Token::Function(name)) => node_type(name).is_some(),
            Some(Token::Name { .. } | Token::Axis(_) | Token::At | Token::Dot | Token::DotDot) => {
                true
            }
            _ => false,
        }
    }

    /// `RelativeLocationPath`, its steps appended to `steps`.
    fn steps(&mut self, steps: &mut Vec<Step>) -> Result<(), SyntaxError> {
        loop {
            let step = self.step()?;
            if self.built.simplified {
                step.append_to(steps);
            } else {
                steps.push(step);
            }
            if self.eat(Token::SlashSlash) {
                steps.push(Step::descendant_or_self());
            } else if !self.eat(Token::Slash) {
                return Ok(());
            }
        }
    }

    fn step(&mut self) -> Result<Step, SyntaxError> {
        let mut axis = Axis::Child;
        let mut token = self.tokens.next().ok_or(SyntaxError)?;
        match token {
            // No predicates: a `[` after one is an error.
            Token::Dot => return Ok(Step::plain(Axis::SelfAxis, NodeTest::Any)),
            Token::DotDot => return Ok(Step::plain(Axis::Parent, NodeTest::Any)),
            Token::At | Token::Axis(_) => {
                axis = match token {
                    Token::Axis(axis) => axis,
                    _ => Axis::Attribute,
                };
                token = self.tokens.next().ok_or(SyntaxError)?;
            }
            _ => {}
        }
        let test = self.node_test(token)?;
        let mut step = Step::plain(axis, test);
        step.predicates = self.predicates()?;
        Ok(step)
    }

    /// The node test that `token` starts.
    fn node_test(&mut self, token: Token<'a>) -> Result<NodeTest, SyntaxError> {
        match token {
            Token::Name {
                prefix: None,
                local: None,
            } => Ok(NodeTest::Principal),
            Token::Name { prefix, local } => {
                let place = self.built.names.len();
                self.built.names.push(NameTest {
                    prefix: prefix.map(Box::from),
                    local: local.map(Box::from),
                });
                Ok(NodeTest::Name(place))
            }
            Token::Function(name) => {
                let mut test = node_type(name).ok_or(SyntaxError)?;
                self.expect(Token::LeftParen)?;
                if let NodeTest::ProcessingInstruction(target) = &mut test
                    && let Some(Token::Literal(literal)) = self
                        .tokens
                        .next_if(|next| matches!(next, Token::Literal(_)))
                {
                    // An empty one is none, as in Blink.
                    *target = Some(literal.trim())
                        .filter(|literal| !literal.is_empty())
                        .map(Box::from);
                }
                self.expect(Token::RightParen)?;
                Ok(test)
            }
            _ => Err(SyntaxError),
        }
    }

    fn predicates(&mut self) -> Result<Vec<Predicate>, SyntaxError> {
        let mut predicates = Vec::new();
        while self.eat(Token::LeftBracket) {
            let expr = self.inner_expression()?;
            self.expect(Token::RightBracket)?;
            let facts = self.built.facts[expr.0];
            let test = match (self.built.get(expr), facts.ty) {
                (Expr::Number(number), _) => PredicateTest::At(*number),
                (_, Type::Number) => PredicateTest::Position,
                _ => PredicateTest::Truth,
            };
            predicates.push(Predicate {
                expr,
                test,
                position: facts.position || test != PredicateTest::Truth,
                size: facts.size,
            });
        }
        Ok(predicates)
    }

    /// `FilterExpr`.
    fn filter_expression(&mut self) -> Result<ExprId, SyntaxError> {
        let primary = match self.tokens.next().ok_or(SyntaxError)? {
            Token::LeftParen => {
                let inner = self.inner_expression()?;
                self.expect(Token::RightParen)?;
                inner
            }
            Token::Literal(text) => self.built.add(Expr::Literal(text.into())),
            Token::Number(number) => self.built.add(Expr::Number(number)),
            Token::Variable => self.built.add(Expr::Literal(Box::default())),
            Token::Function(name) => {
                let arguments = self.arguments()?;
                let function = Function::find(name, arguments.len()).ok_or(SyntaxError)?;
                self.built.add(Expr::Call(function, arguments))
            }
            _ => return Err(SyntaxError),
        };
        let predicates = self.predicates()?;
        if predicates.is_empty() {
            return Ok(primary);
        }
        Ok(self.built.add(Expr::Filter {
            primary,
            predicates,
        }))
    }

    fn arguments(&mut self) -> Result<Vec<ExprId>, SyntaxError> {
        self.expect(Token::LeftParen)?;
        let mut arguments = Vec::new();
        if self.eat(Token::RightParen) {
            return Ok(arguments);
        }
        loop {
            arguments.push(self.inner_expression()?);
            if !self.eat(Token::Comma) {
                self.expect(Token::RightParen)?;
                return Ok(arguments);
            }
        }
    }
}

/// The node test that `name` followed by a parenthesis is, not a function.
fn node_type(name: &str) -> Option<NodeTest> {
    Some(match name {
        "node" => NodeTest::Any,
        "text" => NodeTest::Text,
        "comment" => NodeTest::Comment,
        "processing-instruction" => NodeTest::ProcessingInstruction(None),
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
