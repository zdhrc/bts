//! Parses tokens into the syntax tree.
use crate::ast::{Attr, BinOp, Expr, ExprKind, ObjectItem, TemplatePart, UnaryOp};
use crate::ast::{
    GraphDocument, GraphEdgeStep, GraphHeader, GraphJoin, GraphJoinTarget, GraphOrigin, GraphPath, GraphReferenceKind,
    GraphSplit, GraphStep, GraphVertex, GraphVertexDecl,
};
use crate::ast::{GraphPattern, GraphPatternConstraint, GraphPatternStep, GraphPatternVertex};
use crate::diag::{Diag, DiagPhase, Diags, SrcRange};
use crate::lexing::{Token, TokenKind, Tokens};
use std::fmt;

macro_rules! token {
    ($variant:ident) => {
        |kind| matches!(kind, TokenKind::$variant).then_some(())
    };

    ($variant:ident($value:ident)) => {
        |kind| match kind {
            TokenKind::$variant($value) => Some($value.clone()),
            _ => None,
        }
    };
}

// words with meaning in expression positions, rejected as loop binding names
const RESERVED_WORDS: &[&str] = &[
    "true", "false", "null", "for", "in", "if", "self", "source", "target", "left", "right", "context",
];

#[derive(Debug, Clone, PartialEq)]
struct Parser<'src> {
    tokens: Tokens,
    src: &'src str,
    errors: Errors,
    index: usize,
}

impl<'src> Parser<'src> {
    fn new(tokens: Tokens, src: &'src str) -> Self {
        Self {
            tokens,
            src,
            errors: Vec::new(),
            index: 0,
        }
    }

    fn range(&self, start: usize, end: usize) -> SrcRange {
        SrcRange {
            source: self.tokens[0].range.source,
            start,
            end,
        }
    }

    fn parse_graph(mut self) -> Result<GraphDocument, Errors> {
        let mut paths = Vec::new();
        let mut definitions = Vec::new();
        let mut rules = Vec::new();
        while !self.eof() {
            if self.pattern_opens() {
                match self.parse_rule() {
                    Some(rule) => rules.push(rule),
                    None => break,
                }
                continue;
            }
            if self.check(token!(Plus)) {
                match self.parse_definition() {
                    Some(definition) => definitions.push(definition),
                    None => break,
                }
                continue;
            }
            match self.parse_graph_path() {
                Some(path) => paths.push(path),
                None => break,
            }
        }
        if self.errors.is_empty() {
            Ok(GraphDocument {
                paths,
                definitions,
                rules,
            })
        } else {
            Err(self.errors)
        }
    }

    fn parse_rule(&mut self) -> Option<crate::ast::RewriteRule> {
        use crate::ast::RuleAction;
        let pattern = self.parse_pattern_group(false)?;
        let start = pattern.range.start;
        self.expect(token!(FatArrow), ErrorKind::UnexpectedToken)?;
        let update = self.check(token!(LParen))
            && matches!(self.peek_ahead().kind, TokenKind::Ident(_) | TokenKind::String(_))
            && (self.tokens.get(self.index + 2).is_some_and(|t| t.kind == TokenKind::LBrace)
                || self.tokens.get(self.index + 2).is_some_and(|t| t.kind == TokenKind::RParen)
                    && self.tokens.get(self.index + 3).is_some_and(|t| t.kind == TokenKind::LBrace));
        let action = if self.consume(token!(Bang)).is_some() {
            use crate::ast::Removal;
            let (kind, close) = match self.next().kind {
                TokenKind::LParen => (Removal::Vertex, TokenKind::RParen),
                TokenKind::Pipe => (Removal::Edge, TokenKind::Pipe),
                TokenKind::Slash => (Removal::Path, TokenKind::Slash),
                _ => {
                    self.errors.push(Error::new(ErrorKind::UnexpectedToken, self.peek().range));
                    return None;
                }
            };
            let name = self.parse_graph_name()?;
            self.expect(|t| (*t == close).then_some(()), ErrorKind::UnexpectedToken)?;
            self.expect(token!(Semicolon), ErrorKind::ExpectedStatementEnd)?;
            RuleAction::Remove(kind, name)
        } else if update {
            self.next();
            let name = self.parse_graph_name()?;
            let props = if self.hugs() { self.parse_graph_fields()? } else { Vec::new() };
            let fields = self.element_body()?.unwrap_or_default();
            self.expect(token!(RParen), ErrorKind::UnexpectedToken)?;
            self.body_inside()?;
            self.expect(token!(Semicolon), ErrorKind::ExpectedStatementEnd)?;
            RuleAction::Update(name, props, fields)
        } else {
            RuleAction::Add(Box::new(self.parse_graph_path()?))
        };
        Some(crate::ast::RewriteRule {
            pattern,
            action,
            range: self.range(start, self.tokens[self.index - 1].range.end),
        })
    }

    // a definition is a root path whose head declares a name with an unquoted identifier
    fn parse_definition(&mut self) -> Option<crate::ast::Definition> {
        let start = self.peek().range.start;
        self.expect(token!(Plus), ErrorKind::UnexpectedToken)?;
        if !self.check(token!(LParen)) || !matches!(self.peek_ahead().kind, TokenKind::Ident(_)) {
            let range = if self.check(token!(LParen)) {
                self.peek_ahead().range
            } else {
                self.peek().range
            };
            self.errors.push(Error::new(ErrorKind::ExpectedDefinitionHead, range));
            return None;
        }
        let head_range = self.peek().range;
        let path = self.parse_graph_path()?;
        let GraphOrigin::Vertex(GraphVertex::Declaration(head)) = path.start else {
            self.errors.push(Error::new(ErrorKind::ExpectedDefinitionHead, head_range));
            return None;
        };
        self.plain_header(&head.header)?;
        Some(crate::ast::Definition {
            head,
            steps: path.steps,
            range: self.range(start, path.range.end),
        })
    }

    fn parse_graph_path(&mut self) -> Option<GraphPath> {
        self.parse_path(true)
    }

    fn parse_path(&mut self, root: bool) -> Option<GraphPath> {
        let start_offset = self.peek().range.start;
        let indent = self.graph_indent()?;
        if self.check(token!(Gt)) {
            self.errors.push(Error::new(ErrorKind::OldJoin, self.peek().range));
            return None;
        }
        let mut steps = Vec::new();
        let start = if !root && self.check(token!(Minus)) {
            let edge = self.parse_graph_edge()?;
            if !edge.edges.iter().all(|header| header.kind == "entry") {
                self.errors.push(Error::new(ErrorKind::GraphBoundary, edge.range));
                return None;
            }
            steps.push(GraphStep::Edge(edge));
            GraphOrigin::Vertex(GraphVertex::Boundary)
        } else if self.check(token!(LBrack)) {
            GraphOrigin::Join(self.parse_join()?)
        } else {
            GraphOrigin::Vertex(self.parse_graph_endpoint()?)
        };
        steps.extend(self.parse_graph_steps(indent)?);
        let end = self.peek().range.end;
        if matches!(self.peek().kind, TokenKind::Arrow | TokenKind::LBrack | TokenKind::Gt) {
            self.errors
                .push(Error::new(ErrorKind::UnattachedContinuation, self.peek().range));
            return None;
        }
        if matches!(self.peek().kind, TokenKind::Minus | TokenKind::Upstream | TokenKind::Equals) {
            let kind = if ends_in_split(&steps) {
                ErrorKind::SplitNeedsSelection
            } else {
                ErrorKind::GraphIndentation
            };
            self.errors.push(Error::new(kind, self.peek().range));
            return None;
        }
        if root {
            self.expect(token!(Semicolon), ErrorKind::ExpectedStatementEnd)?;
        }
        Some(GraphPath {
            start,
            steps,
            range: self.range(start_offset, end),
        })
    }

    // `level` is the indentation of the line these steps attach to
    fn parse_graph_steps(&mut self, level: usize) -> Option<Vec<GraphStep>> {
        let mut steps = Vec::new();
        // steps on the current line chain from the preceding vertex
        while self.at_graph_step() && !self.starts_line() {
            if self.check(token!(Equals)) {
                steps.push(GraphStep::Split(self.parse_split()?));
                return Some(steps);
            }
            steps.push(GraphStep::Edge(self.parse_graph_edge()?));
        }
        if !self.at_graph_step() {
            return Some(steps);
        }
        let indent = self.graph_indent()?;
        if indent <= level {
            return Some(steps);
        }
        // aligned continuation lines are arms sharing the preceding vertex as their origin
        let mut arms = Vec::new();
        loop {
            let arm = if self.check(token!(Equals)) {
                vec![GraphStep::Split(self.parse_split()?)]
            } else {
                let mut arm = vec![GraphStep::Edge(self.parse_graph_edge()?)];
                arm.extend(self.parse_graph_steps(indent)?);
                arm
            };
            let splited = matches!(arm.last(), Some(GraphStep::Split(_)));
            arms.push(arm);
            if !self.at_graph_step() {
                break;
            }
            if !self.starts_line() {
                self.errors
                    .push(Error::new(ErrorKind::SplitNeedsSelection, self.peek().range));
                return None;
            }
            let next = self.graph_indent()?;
            if next <= level {
                break;
            }
            if next != indent {
                // deeper lines can only follow a split here, shallower ones match no established level
                let kind = if next > indent && splited {
                    ErrorKind::SplitNeedsSelection
                } else {
                    ErrorKind::GraphIndentation
                };
                self.errors.push(Error::new(kind, self.peek().range));
                return None;
            }
        }
        if arms.len() == 1 {
            steps.extend(arms.remove(0));
        } else {
            steps.push(GraphStep::Arms(arms));
        }
        Some(steps)
    }

    fn at_graph_step(&self) -> bool {
        matches!(self.peek().kind, TokenKind::Minus | TokenKind::Upstream | TokenKind::Equals)
    }

    fn starts_line(&self) -> bool {
        let token = &self.tokens[self.index];
        self.src[token.line_start..token.range.start].trim().is_empty()
    }

    fn graph_indent(&mut self) -> Option<usize> {
        self.graph_indent_at(self.index)
    }

    fn graph_indent_at(&mut self, index: usize) -> Option<usize> {
        let token = &self.tokens[index];
        let prefix = &self.src[token.line_start..token.range.start];
        let indent = prefix.chars().take_while(|ch| matches!(ch, ' ' | '\t')).count();
        if prefix[..indent].contains('\t') {
            self.errors.push(Error::new(ErrorKind::GraphIndentation, token.range));
            return None;
        }
        Some(indent)
    }

    fn parse_split(&mut self) -> Option<GraphSplit> {
        let start = self.peek().range.start;
        let indent = self.graph_indent()?;
        self.expect(token!(Equals), ErrorKind::UnexpectedToken)?;
        self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?;
        let header = self.parse_element_header()?;
        self.plain_header(&header)?;
        self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?;
        self.expect(token!(FatArrow), ErrorKind::UnexpectedToken)?;
        self.parse_split_outputs(start, indent, header)
    }

    fn parse_split_outputs(&mut self, start: usize, indent: usize, header: GraphHeader) -> Option<GraphSplit> {
        self.expect(token!(LBrack), ErrorKind::UnexpectedToken)?;
        let mut entries = Vec::new();
        loop {
            if !matches!(self.peek().kind, TokenKind::Minus) {
                self.errors.push(Error::new(ErrorKind::ExpectedSplitEntry, self.peek().range));
                return None;
            }
            self.graph_indent()?;
            entries.push(self.parse_graph_edge()?);
            if self.consume(token!(Comma)).is_none() {
                break;
            }
            if self.check(token!(RBrack)) {
                break;
            }
        }
        let closing_line = self.peek().line_start;
        self.expect(token!(RBrack), ErrorKind::UnexpectedToken)?;
        let mut continuations = Vec::new();
        let mut sibling_indent = None;
        let mut previous_line = None;
        while matches!(self.peek().kind, TokenKind::Arrow | TokenKind::LBrack | TokenKind::Gt) {
            let line = self.peek().line_start;
            let child_indent = self.graph_indent()?;
            if previous_line == Some(line) {
                self.errors.push(Error::new(ErrorKind::InlineSibling, self.peek().range));
                return None;
            }
            let inline = line == closing_line && continuations.is_empty();
            if !inline {
                if child_indent <= indent {
                    break;
                }
                if let Some(level) = sibling_indent {
                    if child_indent < level {
                        break;
                    }
                    if child_indent != level {
                        self.errors.push(Error::new(ErrorKind::GraphIndentation, self.peek().range));
                        return None;
                    }
                } else {
                    sibling_indent = Some(child_indent);
                }
            }
            let start_offset = self.peek().range.start;
            let origin = if self.consume(token!(Arrow)).is_some() {
                let range = self.peek().range;
                let vertex = self.parse_graph_vertex()?;
                let GraphVertex::Reference(reference) = vertex else {
                    self.errors.push(Error::new(ErrorKind::SelectorDeclaration, range));
                    return None;
                };
                GraphOrigin::Selector(reference)
            } else {
                GraphOrigin::Join(self.parse_join()?)
            };
            let steps = self.parse_graph_steps(child_indent)?;
            let end = self.tokens[self.index - 1].range.end;
            previous_line = Some(self.tokens[self.index - 1].line_start);
            continuations.push(GraphPath {
                start: origin,
                steps,
                range: self.range(start_offset, end),
            });
        }
        let end = self.tokens[self.index - 1].range.end;
        Some(GraphSplit {
            header,
            entries,
            continuations,
            range: self.range(start, end),
        })
    }

    fn parse_join(&mut self) -> Option<GraphJoin> {
        let start = self.peek().range.start;
        let indent = self.graph_indent()?;
        if self.check(token!(Gt)) {
            self.errors.push(Error::new(ErrorKind::OldJoin, self.peek().range));
            return None;
        }
        self.expect(token!(LBrack), ErrorKind::UnexpectedToken)?;
        let mut inputs = Vec::new();
        loop {
            let input = if self.check(token!(LParen)) {
                let source = self.parse_graph_vertex()?;
                if self.check(token!(Comma)) || self.check(token!(RBrack)) {
                    let GraphVertex::Reference(reference) = source else {
                        self.errors.push(Error::new(ErrorKind::UnexpectedToken, self.peek().range));
                        return None;
                    };
                    crate::ast::GraphJoinInput::Reference(reference)
                } else {
                    self.expect(token!(Minus), ErrorKind::UnexpectedToken)?;
                    self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?;
                    let mut edges = vec![self.parse_element_header()?];
                    while self.consume(token!(Comma)).is_some() && !self.check(token!(Pipe)) {
                        edges.push(self.parse_element_header()?);
                    }
                    self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?;
                    self.expect(token!(Arrow), ErrorKind::UnexpectedToken)?;
                    crate::ast::GraphJoinInput::Arc {
                        source: Box::new(source),
                        edges,
                    }
                }
            } else {
                crate::ast::GraphJoinInput::Reference(self.parse_qualified_edge_reference()?)
            };
            inputs.push(input);
            if self.consume(token!(Comma)).is_none() || self.check(token!(RBrack)) {
                break;
            }
        }
        self.expect(token!(RBrack), ErrorKind::UnexpectedToken)?;
        self.expect(token!(Equals), ErrorKind::UnexpectedToken)?;
        self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?;
        let header = self.parse_element_header()?;
        self.plain_header(&header)?;
        self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?;
        self.expect(token!(FatArrow), ErrorKind::UnexpectedToken)?;
        let delivery = if self.inline_connection() {
            Some(self.parse_edge_headers(false)?)
        } else {
            None
        };
        let target = if delivery.is_none() && self.check(token!(LBrack)) {
            GraphJoinTarget::Branches(Box::new(self.parse_split_outputs(start, indent, header.clone())?))
        } else {
            GraphJoinTarget::Endpoint(Box::new(self.parse_graph_endpoint()?))
        };
        let end = self.tokens[self.index - 1].range.end;
        Some(GraphJoin {
            name: header.name,
            name_range: header.name_range,
            kind: header.kind,
            kind_range: header.kind_range,
            inputs,
            delivery,
            props: header.props,
            body: header.body.map(|body| *body),
            target,
            range: self.range(start, end),
        })
    }

    fn parse_qualified_edge_reference(&mut self) -> Option<Expr> {
        if self.check(token!(Slash)) {
            return self.parse_pattern_reference();
        }
        let start = self.peek().range.start;
        let kind = if self.consume(token!(LParen)).is_some() {
            GraphReferenceKind::Vertex
        } else {
            self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?;
            GraphReferenceKind::Edge
        };
        self.parse_reference_path(start, kind)
    }

    fn parse_reference_path(&mut self, start: usize, kind: GraphReferenceKind) -> Option<Expr> {
        let mut expr = self.parse_graph_reference(start, kind)?;
        while self.consume(token!(Dot)).is_some() {
            expr = self.parse_graph_member(expr)?;
        }
        Some(expr)
    }

    fn parse_graph_member(&mut self, target: Expr) -> Option<Expr> {
        let vertex = self.consume(token!(LParen)).is_some();
        if !vertex {
            self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?;
        }
        let name = self.parse_graph_name()?;
        let mut indices = Vec::new();
        while self.consume(token!(LBrack)).is_some() {
            let index = self.parse_expr()?;
            self.expect(token!(RBrack), ErrorKind::UnexpectedToken)?;
            indices.push(index);
        }
        let end = self.peek().range.end;
        if vertex {
            self.expect(token!(RParen), ErrorKind::UnexpectedToken)?;
        } else {
            self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?;
        }
        let range = self.range(target.range.start, end);
        let mut member = Expr::new(
            ExprKind::GraphMember {
                target: Box::new(target),
                name,
                kind: if vertex {
                    GraphReferenceKind::Vertex
                } else {
                    GraphReferenceKind::Edge
                },
            },
            range,
        );
        for index in indices {
            member = Expr::new(
                ExprKind::Index {
                    target: Box::new(member),
                    index: Box::new(index),
                },
                range,
            );
        }
        Some(member)
    }

    fn parse_pattern_reference(&mut self) -> Option<Expr> {
        let mut group = self.parse_pattern_group(false)?;
        if self.check(token!(Dot)) && matches!(self.peek_ahead().kind, TokenKind::LParen | TokenKind::Pipe) {
            self.next();
            let vertex = self.consume(token!(LParen)).is_some();
            if !vertex {
                self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?;
            }
            let range = self.peek().range;
            let name = self.parse_graph_name()?;
            if vertex {
                self.expect(token!(RParen), ErrorKind::UnexpectedToken)?;
            } else {
                self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?;
            }
            if !group.declares(&name, vertex) {
                self.errors.push(Error::new(ErrorKind::PatternSelection, range));
                return None;
            }
            group.access = Some(name);
            group.range.end = self.tokens[self.index - 1].range.end;
        }
        let range = group.range;
        Some(Expr::new(ExprKind::PatternRef(Box::new(group)), range))
    }

    fn pattern_opens(&self) -> bool {
        self.check(token!(Slash))
            && (self.peek_ahead().kind == TokenKind::Colon
                || matches!(self.peek_ahead().kind, TokenKind::Ident(_) | TokenKind::String(_))
                    && self.tokens.get(self.index + 2).is_some_and(|t| t.kind == TokenKind::Colon))
    }

    fn parse_pattern_group(&mut self, relative: bool) -> Option<GraphPattern> {
        let start = self.peek().range.start;
        self.expect(token!(Slash), ErrorKind::UnexpectedToken)?;
        let (header, count, _) = self.parse_pattern_header(false)?;
        let name = header.name;
        // how the search runs is a property of the quantifier, the query over its matches is the body
        let mut props = header.props.unwrap_or_default();
        if let Some(key) = props.iter().find(|p| !matches!(p.key.as_str(), "from" | "shortest")) {
            self.errors.push(Error::new(
                ErrorKind::PatternBody,
                self.range(key.range.start, key.range.start + key.key.len()),
            ));
            return None;
        }
        let body = self.element_body()?.unwrap_or_default();
        if let Some(key) = body.iter().find(|p| matches!(p.key.as_str(), "from" | "shortest")) {
            self.errors.push(Error::new(
                ErrorKind::PatternProperty,
                self.range(key.range.start, key.range.start + key.key.len()),
            ));
            return None;
        }
        props.extend(body);
        let kind = match header.kind.as_str() {
            "all" => crate::ast::PatternKind::All,
            "any" => crate::ast::PatternKind::Any,
            "none" => crate::ast::PatternKind::None,
            _ => {
                self.errors.push(Error::new(ErrorKind::PatternKind, header.kind_range));
                return None;
            }
        };
        let mut paths = Vec::new();
        loop {
            paths.push(self.parse_pattern_path(relative)?);
            if self.consume(token!(Comma)).is_none() || self.check(token!(Slash)) && !self.pattern_opens() {
                break;
            }
        }
        self.expect(token!(Slash), ErrorKind::UnexpectedToken)?;
        Some(GraphPattern {
            kind,
            name,
            count,
            access: None,
            props,
            paths,
            range: self.range(start, self.tokens[self.index - 1].range.end),
        })
    }

    fn parse_pattern_path(&mut self, relative: bool) -> Option<crate::ast::PatternPath> {
        let first = if matches!(self.peek().kind, TokenKind::LParen | TokenKind::Pipe) {
            Some(self.parse_pattern_vertex()?)
        } else {
            None
        };
        let mut parts = Vec::new();
        while self.pattern_opens() || matches!(self.peek().kind, TokenKind::Minus | TokenKind::Upstream) {
            if self.pattern_opens() {
                parts.push(crate::ast::PatternPart::Group(self.parse_pattern_group(true)?));
                continue;
            }
            let step_start = self.peek().range.start;
            let connector = &self.next().kind;
            let backward = *connector == TokenKind::Upstream;
            self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?;
            let mut edges = vec![self.parse_pattern_constraint(GraphReferenceKind::Edge)?];
            while self.consume(token!(Comma)).is_some() && !self.check(token!(Pipe)) {
                edges.push(self.parse_pattern_constraint(GraphReferenceKind::Edge)?);
            }
            self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?;
            let direction = if backward {
                self.expect(token!(Minus), ErrorKind::UnexpectedToken)?;
                crate::model::Direction::Directed
            } else {
                self.parse_connection_direction()?
            };
            let target = self.parse_pattern_vertex()?;
            parts.push(crate::ast::PatternPart::Step(GraphPatternStep {
                backward,
                edges,
                direction,
                target,
                range: self.range(step_start, self.tokens[self.index - 1].range.end),
            }));
        }
        if first.is_none()
            && (parts.is_empty() || !relative && !matches!(parts.first(), Some(crate::ast::PatternPart::Group(_))))
        {
            self.errors
                .push(Error::new(ErrorKind::ExpectedGraphVertex, self.peek().range));
            return None;
        }
        Some(crate::ast::PatternPath { start: first, parts })
    }

    fn pattern_count(&mut self) -> Option<Option<crate::ast::PatternCount>> {
        if !self.check(token!(LBrack)) {
            return Some(None);
        }
        let start = self.next().range.start;
        let lower = self.consume(token!(Number(n)));
        let interval = self.consume(token!(Interval)).is_some();
        let upper = if interval {
            self.consume(token!(Number(n)))
        } else {
            lower.clone()
        };
        let end = self.peek().range.end;
        self.expect(token!(RBrack), ErrorKind::InvalidCount)?;
        let range = self.range(start, end);
        let (min, max) = match (
            lower.as_deref().unwrap_or("0").parse::<u64>(),
            upper.as_deref().map(str::parse::<u64>).transpose(),
        ) {
            (Ok(min), Ok(max)) if (lower.is_some() || max.is_some()) && max.is_none_or(|max| min <= max) => (min, max),
            _ => {
                self.errors.push(Error::new(ErrorKind::InvalidCount, range));
                return None;
            }
        };
        Some(Some(crate::ast::PatternCount { min, max, range }))
    }

    fn parse_pattern_vertex(&mut self) -> Option<GraphPatternVertex> {
        let start = self.peek().range.start;
        let (wrapper, close) = if self.consume(token!(Pipe)).is_some() {
            (GraphReferenceKind::Edge, TokenKind::Pipe)
        } else {
            self.expect(token!(LParen), ErrorKind::ExpectedGraphVertex)?;
            (GraphReferenceKind::Vertex, TokenKind::RParen)
        };
        if self.check(token!(Colon))
            || (matches!(self.peek().kind, TokenKind::String(_) | TokenKind::Ident(_))
                && self.peek_ahead().kind == TokenKind::Colon)
        {
            let constraint = self.parse_pattern_constraint(wrapper)?;
            if wrapper == GraphReferenceKind::Vertex
                && !constraint.exact
                && constraint.kind == "set"
                && self.check(token!(LParen))
                && constraint.name.is_none()
                && constraint.count.is_none()
                && constraint.props.is_none()
            {
                let mut members = vec![self.parse_pattern_vertex()?];
                while self.consume(token!(Comma)).is_some() && !self.check(token!(RParen)) {
                    members.push(self.parse_pattern_vertex()?);
                }
                self.expect(token!(RParen), ErrorKind::UnexpectedToken)?;
                return Some(GraphPatternVertex::Set(
                    members,
                    self.range(start, self.tokens[self.index - 1].range.end),
                ));
            }
            self.expect(|kind| (*kind == close).then_some(()), ErrorKind::UnexpectedToken)?;
            Some(GraphPatternVertex::Constraint(constraint))
        } else {
            self.parse_reference_path(start, wrapper).map(GraphPatternVertex::Reference)
        }
    }

    fn parse_pattern_constraint(&mut self, wrapper: GraphReferenceKind) -> Option<GraphPatternConstraint> {
        let (header, count, exact) = self.parse_pattern_header(true)?;
        if self.check(token!(LBrace)) {
            self.errors.push(Error::new(ErrorKind::PropertiesHug, self.peek().range));
            return None;
        }
        Some(GraphPatternConstraint {
            wrapper,
            exact,
            kind_range: header.kind_range,
            count,
            name: header.name,
            kind: header.kind,
            props: header.props,
            range: header.range,
        })
    }

    fn parse_graph_vertex(&mut self) -> Option<GraphVertex> {
        self.graph_indent()?;
        let start = self.peek().range.start;
        self.expect(token!(LParen), ErrorKind::ExpectedGraphVertex)?;
        let declaration = self.typed_header(self.index);
        if declaration {
            let header = self.parse_graph_header()?;
            let body = self.element_body()?;
            let mut vertices = Vec::new();
            let mut paths = Vec::new();
            let mut members = Vec::new();
            while !self.check(token!(RParen)) {
                if matches!(header.kind.as_str(), "graph" | "composition") {
                    paths.push(self.parse_path(false)?);
                } else if header.kind == "set" {
                    vertices.push(self.parse_graph_vertex()?);
                } else if self.check(token!(LParen)) && self.typed_header(self.index + 1) {
                    // a declaration inside another kind is a graph the vertex holds
                    paths.push(self.parse_path(false)?);
                } else {
                    members.push(self.parse_expr()?);
                }
                if self.consume(token!(Comma)).is_none() {
                    if !self.check(token!(RParen)) {
                        self.errors
                            .push(Error::new(ErrorKind::ExpectedMemberComma, self.peek().range));
                        return None;
                    }
                    break;
                }
            }
            let end = self.peek().range.end;
            self.expect(token!(RParen), ErrorKind::UnexpectedToken)?;
            self.body_inside()?;
            Some(GraphVertex::Declaration(GraphVertexDecl {
                vertices,
                paths,
                members,
                header,
                body,
                range: self.range(start, end),
            }))
        } else {
            if self.binding_at(self.index + 1) {
                return self.parse_iteration(start, GraphReferenceKind::Vertex);
            }
            let reference = self.parse_reference_path(start, GraphReferenceKind::Vertex)?;
            if self.check(token!(LBrace)) {
                self.errors.push(Error::new(ErrorKind::ReferenceBody, self.peek().range));
                return None;
            }
            Some(GraphVertex::Reference(reference))
        }
    }

    fn parse_iteration(&mut self, start: usize, kind: GraphReferenceKind) -> Option<GraphVertex> {
        let range = self.peek().range;
        let name = self.parse_graph_name()?;
        let bindings = self.parse_indices()?;
        let mut target = Expr::new(ExprKind::Ref { path: vec![name] }, range);
        for binding in &bindings {
            let index = Expr::new(
                ExprKind::Ref {
                    path: vec![binding.variable.clone()],
                },
                binding.range,
            );
            target = Expr::new(
                ExprKind::Index {
                    target: Box::new(target),
                    index: Box::new(index),
                },
                self.range(range.start, binding.range.end),
            );
        }
        let end = self.peek().range.end;
        match kind {
            GraphReferenceKind::Vertex => self.expect(token!(RParen), ErrorKind::UnexpectedToken)?,
            GraphReferenceKind::Edge => self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?,
        }
        let mut reference = Expr::new(
            ExprKind::GraphRef {
                kind,
                target: Box::new(target),
            },
            self.range(start, end),
        );
        while self.consume(token!(Dot)).is_some() {
            reference = self.parse_graph_member(reference)?;
        }
        Some(GraphVertex::Iteration(bindings, reference))
    }

    fn binding_at(&self, at: usize) -> bool {
        matches!(self.tokens.get(at..at+3), Some([a,b,c]) if a.kind == TokenKind::LBrack && matches!(b.kind, TokenKind::Ident(_)) && matches!(&c.kind, TokenKind::Ident(word) if word == "in"))
    }

    fn typed_header(&self, mut at: usize) -> bool {
        if matches!(
            self.tokens.get(at).map(|t| &t.kind),
            Some(TokenKind::Ident(_) | TokenKind::String(_))
        ) {
            at += 1;
            while self.binding_at(at) {
                // a bound may hold brackets of its own
                let mut depth = 0usize;
                let Some(end) = self.tokens[at..].iter().position(|t| {
                    match t.kind {
                        TokenKind::LBrack => depth += 1,
                        TokenKind::RBrack => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                }) else {
                    return false;
                };
                at += end + 1;
            }
        }
        self.tokens.get(at).is_some_and(|t| t.kind == TokenKind::Colon)
    }

    // an arithmetic expression, so the interval operator ends the first bound
    fn index_bound(&mut self) -> Option<Expr> {
        self.parse_binary(6)
    }

    fn plain_header(&mut self, header: &GraphHeader) -> Option<()> {
        if let Some(binding) = header.indices.first() {
            self.errors.push(Error::new(ErrorKind::IndexPosition, binding.range));
            return None;
        }
        Some(())
    }

    fn parse_indices(&mut self) -> Option<Vec<crate::ast::IndexBinding>> {
        let mut indices = Vec::new();
        while self.binding_at(self.index) {
            let start = self.next().range.start;
            let variable = self.parse_for_binding()?;
            self.next();
            let first = self.index_bound()?;
            self.expect(token!(Interval), ErrorKind::IndexBound)?;
            let last = self.index_bound()?;
            let end = self.peek().range.end;
            self.expect(token!(RBrack), ErrorKind::UnexpectedToken)?;
            indices.push(crate::ast::IndexBinding {
                variable,
                bounds: (first, last),
                range: self.range(start, end),
            });
        }
        Some(indices)
    }

    fn parse_graph_header(&mut self) -> Option<GraphHeader> {
        let (mut header, _) = self.parse_header_identity(false)?;
        if self.check(token!(LBrack)) {
            self.errors.push(Error::new(ErrorKind::PatternCount, self.peek().range));
            return None;
        }
        self.header_properties(&mut header)?;
        Some(header)
    }

    fn parse_pattern_header(&mut self, allow_exact: bool) -> Option<(GraphHeader, Option<crate::ast::PatternCount>, bool)> {
        let (mut header, exact) = self.parse_header_identity(allow_exact)?;
        self.plain_header(&header)?;
        let count = self.pattern_count()?;
        header.range.end = self.tokens[self.index - 1].range.end;
        self.header_properties(&mut header)?;
        Some((header, count, exact))
    }

    // properties hug what they configure, so a brace after a space is never one
    fn hugs(&self) -> bool {
        self.check(token!(LBrace)) && self.index > 0 && self.tokens[self.index - 1].range.end == self.peek().range.start
    }

    fn header_properties(&mut self, header: &mut GraphHeader) -> Option<()> {
        if self.hugs() {
            header.props = Some(self.parse_graph_fields()?);
            header.range.end = self.tokens[self.index - 1].range.end;
            if self.hugs() {
                self.errors.push(Error::new(ErrorKind::BodySpacing, self.peek().range));
                return None;
            }
        }
        Some(())
    }

    // a spaced brace group after a header is the body
    fn element_body(&mut self) -> Option<Option<Vec<Attr>>> {
        if !self.check(token!(LBrace)) {
            return Some(None);
        }
        let open = self.peek().range;
        let body = self.parse_graph_fields()?;
        if self.check(token!(LBrace)) {
            self.errors.push(Error::new(ErrorKind::PropertiesHug, open));
            return None;
        }
        Some(Some(body))
    }

    fn body_inside(&mut self) -> Option<()> {
        if self.check(token!(LBrace)) {
            self.errors.push(Error::new(ErrorKind::BodyInside, self.peek().range));
            return None;
        }
        Some(())
    }

    fn parse_element_header(&mut self) -> Option<GraphHeader> {
        let mut header = self.parse_graph_header()?;
        header.body = self.element_body()?.map(Box::new);
        Some(header)
    }

    fn parse_header_identity(&mut self, allow_exact: bool) -> Option<(GraphHeader, bool)> {
        let start = self.peek().range.start;
        let name_range = (!self.check(token!(Colon))).then_some(self.peek().range);
        let name = if name_range.is_some() {
            Some(self.parse_graph_name()?)
        } else {
            None
        };
        let indices = self.parse_indices()?;
        self.expect(token!(Colon), ErrorKind::ExpectedGraphKind)?;
        let exact = allow_exact && self.consume(token!(Equals)).is_some();
        let mut kind_range = self.peek().range;
        let mut kind = self.expect(token!(Ident(value)), ErrorKind::ExpectedGraphKind)?;
        // a provider's name and a dot before the kind say whose kind it is
        if self.check(token!(Dot)) && self.tokens[self.index - 1].range.end == self.peek().range.start {
            self.consume(token!(Dot));
            let name = self.expect(token!(Ident(value)), ErrorKind::ExpectedGraphKind)?;
            kind = format!("{kind}.{name}");
        }
        let end = self.tokens[self.index - 1].range.end;
        kind_range.end = end;
        Some((
            GraphHeader {
                indices,
                name,
                name_range,
                kind,
                kind_range,
                props: None,
                body: None,
                range: self.range(start, end),
            },
            exact,
        ))
    }

    fn parse_graph_name(&mut self) -> Option<String> {
        self.expect(
            |kind| match kind {
                TokenKind::Ident(name) | TokenKind::String(name) => Some(name.clone()),
                _ => None,
            },
            ErrorKind::ExpectedGraphName,
        )
    }

    fn parse_graph_fields(&mut self) -> Option<Vec<Attr>> {
        self.expect(token!(LBrace), ErrorKind::UnexpectedToken)?;
        let fields = self.parse_field_list()?;
        self.expect(token!(RBrace), ErrorKind::UnexpectedToken)?;
        Some(fields)
    }

    fn parse_field_list(&mut self) -> Option<Vec<Attr>> {
        let mut fields = Vec::new();
        while !self.check(token!(RBrace)) && !self.eof() {
            let range = self.peek().range;
            let key = self.expect(token!(Ident(value)), ErrorKind::ExpectedIdentifier)?;
            // a key that goes on into the value it names assigns that place
            if self.check(token!(LBrack)) || self.check(token!(Dot)) {
                let head = Expr::new(ExprKind::Ref { path: vec![key.clone()] }, range);
                let place = self.postfix(head)?;
                self.expect(token!(Colon), ErrorKind::UnexpectedToken)?;
                let value = self.parse_expr()?;
                let range = self.range(range.start, value.range.end);
                let kind = ExprKind::Place {
                    place: Box::new(place),
                    value: Box::new(value),
                };
                fields.push(Attr {
                    key,
                    value: Expr::new(kind, range),
                    range,
                });
            } else {
                fields.push(self.parse_attr(key, range)?);
            }
            if self.consume(token!(Comma)).is_none() && !self.check(token!(RBrace)) {
                self.errors.push(Error::new(ErrorKind::ExpectedFieldComma, self.peek().range));
                return None;
            }
        }
        Some(fields)
    }

    fn parse_connection_direction(&mut self) -> Option<crate::model::Direction> {
        if self.consume(token!(Minus)).is_some() {
            Some(crate::model::Direction::Undirected)
        } else {
            self.expect(token!(Arrow), ErrorKind::UnexpectedToken)?;
            Some(crate::model::Direction::Directed)
        }
    }

    fn parse_graph_endpoint(&mut self) -> Option<GraphVertex> {
        if self.check(token!(Pipe)) {
            self.graph_indent()?;
            if self.binding_at(self.index + 2) {
                let start = self.next().range.start;
                return self.parse_iteration(start, GraphReferenceKind::Edge);
            }
            self.parse_qualified_edge_reference().map(GraphVertex::Reference)
        } else {
            self.parse_graph_vertex()
        }
    }

    fn inline_connection(&self) -> bool {
        self.check(token!(Pipe)) && self.typed_header(self.index + 1)
    }

    fn parse_edge_headers(&mut self, backward: bool) -> Option<(Vec<GraphHeader>, crate::model::Direction)> {
        self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?;
        let mut edges = vec![self.parse_element_header()?];
        while self.consume(token!(Comma)).is_some() && !self.check(token!(Pipe)) {
            edges.push(self.parse_element_header()?);
        }
        self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?;
        let direction = if backward {
            self.expect(token!(Minus), ErrorKind::UnexpectedToken)?;
            crate::model::Direction::Directed
        } else {
            self.parse_connection_direction()?
        };
        Some((edges, direction))
    }

    fn parse_graph_edge(&mut self) -> Option<GraphEdgeStep> {
        let start = self.peek().range.start;
        let connector = &self.next().kind;
        let backward = *connector == TokenKind::Upstream;
        let (edges, direction) = self.parse_edge_headers(backward)?;
        let mut series = Vec::new();
        while self.inline_connection() {
            series.push(self.parse_edge_headers(false)?);
        }
        let target = if matches!(self.peek().kind, TokenKind::Comma | TokenKind::RParen)
            && edges.iter().all(|header| header.kind == "exit")
        {
            GraphVertex::Boundary
        } else {
            self.parse_graph_endpoint()?
        };
        let end = self.tokens[self.index - 1].range.end;
        Some(GraphEdgeStep {
            backward,
            series,
            edges,
            direction,
            target,
            range: self.range(start, end),
        })
    }

    // the opening boundary has already been consumed
    fn parse_graph_reference(&mut self, start: usize, kind: GraphReferenceKind) -> Option<Expr> {
        let closing = match kind {
            GraphReferenceKind::Vertex => TokenKind::RParen,
            GraphReferenceKind::Edge => TokenKind::Pipe,
        };
        let quoted_name = matches!(self.peek().kind, TokenKind::String(_))
            && (self.peek_ahead().kind == closing || self.peek_ahead().kind == TokenKind::LBrack);
        let target = if quoted_name {
            let range = self.peek().range;
            let name = self.parse_graph_name()?;
            self.postfix(Expr::new(ExprKind::Ref { path: vec![name] }, range))?
        } else {
            self.parse_expr()?
        };
        let end = self.peek().range.end;
        match kind {
            GraphReferenceKind::Vertex => self.expect(token!(RParen), ErrorKind::UnexpectedToken)?,
            GraphReferenceKind::Edge => self.expect(token!(Pipe), ErrorKind::UnexpectedToken)?,
        }
        Some(Expr::new(
            ExprKind::GraphRef {
                kind,
                target: Box::new(target),
            },
            self.range(start, end),
        ))
    }

    fn parse_attr(&mut self, key: String, range: SrcRange) -> Option<Attr> {
        self.expect(token!(Colon), ErrorKind::UnexpectedToken)?;
        let value = match self.peek().kind {
            TokenKind::GiveOpen | TokenKind::TakeOpen | TokenKind::SameName => self.parse_port(&key)?,
            _ => self.parse_expr()?,
        };
        let range = self.range(range.start, value.range.end);

        Some(Attr { key, value, range })
    }

    fn parse_port(&mut self, field: &str) -> Option<Expr> {
        use crate::ast::{Port, PortDirection, PortSource};
        let first = self.next().clone();
        let start = first.range.start;
        let takes = first.kind != TokenKind::GiveOpen;
        let source = PortSource {
            wire: None,
            vertex: None,
            field: field.to_owned(),
        };
        if first.kind == TokenKind::SameName {
            return Some(Expr::new(
                ExprKind::Port(Box::new(Port {
                    header: None,
                    direction: PortDirection::Take(vec![source]),
                })),
                first.range,
            ));
        }
        let lists_inputs = |parser: &Self| {
            matches!(&parser.peek().kind, TokenKind::Ident(key) if key == "inputs")
                && parser.peek_ahead().kind == TokenKind::Colon
                && parser
                    .tokens
                    .get(parser.index + 2)
                    .is_some_and(|t| t.kind == TokenKind::LBrack)
        };
        let header = if !takes || (self.typed_header(self.index) && !lists_inputs(self)) {
            let header = self.parse_graph_header()?;
            self.plain_header(&header)?;
            if takes && self.check(token!(LBrace)) {
                self.errors.push(Error::new(ErrorKind::PropertiesHug, self.peek().range));
                return None;
            }
            Some(header)
        } else {
            None
        };
        let direction = if takes {
            let inputs = if lists_inputs(self) {
                self.next();
                self.next();
                self.parse_port_inputs()?
            } else if self.check(token!(GiveClose)) || (header.is_some() && self.check(token!(TakeClose))) {
                vec![source]
            } else {
                vec![self.parse_port_source()?]
            };
            if self.consume(token!(GiveClose)).is_some() {
                PortDirection::Relay(inputs)
            } else {
                self.expect(token!(TakeClose), ErrorKind::UnexpectedToken)?;
                PortDirection::Take(inputs)
            }
        } else {
            let value = self.parse_wire_payload()?;
            self.expect(token!(GiveClose), ErrorKind::UnexpectedToken)?;
            PortDirection::Give(value)
        };
        Some(Expr::new(
            ExprKind::Port(Box::new(Port { header, direction })),
            self.range(start, self.tokens[self.index - 1].range.end),
        ))
    }

    fn parse_wire_payload(&mut self) -> Option<Expr> {
        let range = self.peek().range;
        if self.check(token!(GiveClose)) {
            return Some(Expr::new(ExprKind::Null, range));
        }
        self.expect(token!(LBrace), ErrorKind::UnexpectedToken)?;
        if self.consume(token!(RBrace)).is_some() {
            // the old form wrote an empty properties slot ahead of the payload
            if self.check(token!(LBrace)) {
                self.errors.push(Error::new(ErrorKind::PropertiesHug, range));
                return None;
            }
            return Some(Expr::new(
                ExprKind::Null,
                self.range(range.start, self.tokens[self.index - 1].range.end),
            ));
        }
        if self.peek_ahead().kind == TokenKind::Colon && matches!(self.peek().kind, TokenKind::Ident(_)) {
            let fields = self.parse_field_list()?;
            let end = self.peek().range.end;
            self.expect(token!(RBrace), ErrorKind::UnexpectedToken)?;
            return Some(Expr::new(
                ExprKind::Object(fields.into_iter().map(ObjectItem::Attr).collect()),
                self.range(range.start, end),
            ));
        }
        let value = self.parse_expr()?;
        self.expect(token!(RBrace), ErrorKind::UnexpectedToken)?;
        Some(value)
    }

    fn parse_port_source(&mut self) -> Option<crate::ast::PortSource> {
        let vertex = if self.check(token!(LParen)) {
            let start = self.next().range.start;
            let vertex = self.parse_graph_reference(start, GraphReferenceKind::Vertex)?;
            self.expect(token!(Dot), ErrorKind::UnexpectedToken)?;
            Some(vertex)
        } else {
            None
        };
        let field = self.expect(token!(Ident(value)), ErrorKind::ExpectedIdentifier)?;
        Some(crate::ast::PortSource {
            vertex,
            field,
            wire: None,
        })
    }

    fn parse_port_inputs(&mut self) -> Option<Vec<crate::ast::PortSource>> {
        self.expect(token!(LBrack), ErrorKind::UnexpectedToken)?;
        let mut inputs = Vec::new();
        loop {
            self.expect(token!(LBrace), ErrorKind::UnexpectedToken)?;
            let mut from = None;
            let mut wire = None;
            loop {
                let key_at = self.peek().range;
                let key = self.expect(token!(Ident(value)), ErrorKind::ExpectedIdentifier)?;
                self.expect(token!(Colon), ErrorKind::UnexpectedToken)?;
                match key.as_str() {
                    "from" if from.is_none() => from = Some(self.parse_port_source()?),
                    "wire" if wire.is_none() => {
                        wire = Some(self.parse_qualified_edge_reference()?);
                    }
                    _ => {
                        self.errors.push(Error::new(ErrorKind::InvalidPortInput, key_at));
                        return None;
                    }
                }
                if self.consume(token!(Comma)).is_none() || self.check(token!(RBrace)) {
                    break;
                }
            }
            let Some(mut source) = from else {
                self.errors.push(Error::new(ErrorKind::InvalidPortInput, self.peek().range));
                return None;
            };
            source.wire = wire;
            inputs.push(source);
            self.expect(token!(RBrace), ErrorKind::UnexpectedToken)?;
            if self.consume(token!(Comma)).is_none() || self.check(token!(RBrack)) {
                break;
            }
        }
        self.expect(token!(RBrack), ErrorKind::UnexpectedToken)?;
        Some(inputs)
    }

    // one expression that must consume all input
    fn parse_expression(mut self) -> Result<Expr, Errors> {
        let expr = self.parse_expr();
        if !self.eof() {
            self.errors.push(Error::new(ErrorKind::UnexpectedToken, self.peek().range));
        }
        match (expr, self.errors.is_empty()) {
            (Some(expr), true) => Ok(expr),
            _ => Err(self.errors),
        }
    }

    fn parse_expr(&mut self) -> Option<Expr> {
        self.parse_conditional()
    }

    // cond ? then : otherwise, right associative
    fn parse_conditional(&mut self) -> Option<Expr> {
        let cond = self.parse_binary(1)?;

        if self.consume(token!(Question)).is_none() {
            return Some(cond);
        }

        let then = self.parse_expr()?;
        self.expect(token!(Colon), ErrorKind::ExpectedTernaryColon)?;
        let otherwise = self.parse_conditional()?;

        let range = self.range(cond.range.start, otherwise.range.end);
        Some(Expr::new(
            ExprKind::Cond {
                cond: Box::new(cond),
                then: Box::new(then),
                otherwise: Box::new(otherwise),
            },
            range,
        ))
    }

    // left associative binary operators via precedence climbing
    fn parse_binary(&mut self, min_level: u8) -> Option<Expr> {
        let mut lhs = self.parse_unary()?;

        while let Some((op, level)) = bin_op(&self.peek().kind) {
            if level < min_level {
                break;
            }
            self.next();

            let rhs = self.parse_binary(level + 1)?;
            let range = self.range(lhs.range.start, rhs.range.end);
            lhs = Expr::new(
                ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                range,
            );
        }

        Some(lhs)
    }

    fn parse_unary(&mut self) -> Option<Expr> {
        let range = self.peek().range;
        let op = match &self.peek().kind {
            TokenKind::Minus => UnaryOp::Neg,
            TokenKind::Bang => UnaryOp::Not,
            _ => return self.parse_postfix(),
        };
        self.next();

        let operand = self.parse_unary()?;
        let range = self.range(range.start, operand.range.end);
        Some(Expr::new(
            ExprKind::Unary {
                op,
                operand: Box::new(operand),
            },
            range,
        ))
    }

    // x[i] and x.f, .f sugars to ["f"], x[a:b] slices
    fn parse_postfix(&mut self) -> Option<Expr> {
        let expr = self.parse_primary()?;
        self.postfix(expr)
    }

    fn postfix(&mut self, mut expr: Expr) -> Option<Expr> {
        loop {
            match &self.peek().kind {
                TokenKind::LBrack => {
                    self.next();
                    let expr_start = expr.range.start;

                    let start = if self.check(token!(Colon)) {
                        None
                    } else {
                        Some(self.parse_expr()?)
                    };

                    let kind = if self.consume(token!(Colon)).is_some() {
                        let end = if self.check(token!(RBrack)) {
                            None
                        } else {
                            Some(self.parse_expr()?)
                        };
                        ExprKind::Slice {
                            target: Box::new(expr),
                            start: start.map(Box::new),
                            end: end.map(Box::new),
                        }
                    } else {
                        let index = start.expect("an index without a colon parsed an expression");
                        ExprKind::Index {
                            target: Box::new(expr),
                            index: Box::new(index),
                        }
                    };

                    let end = self.peek().range.end;
                    self.expect(token!(RBrack), ErrorKind::UnexpectedToken)?;

                    expr = Expr::new(kind, self.range(expr_start, end));
                }
                TokenKind::Dot => {
                    self.next();
                    if matches!(self.peek().kind, TokenKind::Pipe | TokenKind::LParen) {
                        expr = self.parse_graph_member(expr)?;
                        continue;
                    }
                    let name_range = self.peek().range;
                    let name = self.expect(token!(Ident(value)), ErrorKind::ExpectedAccessorField)?;

                    let range = self.range(expr.range.start, name_range.end);
                    // a dot extends a reference path, on anything else it sugars to a string index
                    expr = match expr.kind {
                        ExprKind::Ref { mut path } => {
                            path.push(name);
                            Expr::new(ExprKind::Ref { path }, range)
                        }
                        kind => Expr::new(
                            ExprKind::Index {
                                target: Box::new(Expr::new(kind, expr.range)),
                                index: Box::new(Expr::new(ExprKind::Str(name), name_range)),
                            },
                            range,
                        ),
                    };
                }
                _ => break,
            }
        }

        Some(expr)
    }

    // a template arrives as literal chunks around expression holes
    fn parse_template(&mut self) -> Option<Expr> {
        let start = self.peek().range.start;
        self.expect(token!(TemplateOpen), ErrorKind::ExpectedStringLiteral)?;

        let mut parts = Vec::new();
        loop {
            if let Some(value) = self.consume(token!(TemplateChunk(value))) {
                parts.push(TemplatePart::Lit(value));
            } else if self.check(token!(InterpOpen)) {
                let open = self.peek().range;
                self.next();
                match self.parse_interpolation() {
                    Some((expr, end)) => parts.push(TemplatePart::Ref {
                        expr,
                        range: self.range(open.start, end),
                    }),
                    None => self.skip_interpolation(),
                }
            } else if self.check(token!(TemplateClose)) {
                let end = self.peek().range.end;
                self.next();
                return Some(Expr::new(ExprKind::Template(parts), self.range(start, end)));
            } else {
                // lexing closes every template it emits, so this is unreachable
                self.errors.push(Error::new(ErrorKind::UnexpectedToken, self.peek().range));
                return None;
            }
        }
    }

    // a hole holds one full expression
    fn parse_interpolation(&mut self) -> Option<(Expr, usize)> {
        let expr = self.parse_expr()?;
        let end = self.peek().range.end;
        self.expect(token!(InterpClose), ErrorKind::UnexpectedToken)?;
        Some((expr, end))
    }

    // drops a bad hole's tokens through its closing brace so the template resumes
    fn skip_interpolation(&mut self) {
        while !self.check(token!(TemplateClose)) && !self.eof() {
            if self.consume(token!(InterpClose)).is_some() {
                return;
            }
            self.next();
        }
    }

    fn parse_primary(&mut self) -> Option<Expr> {
        match &self.peek().kind {
            TokenKind::Slash => self.parse_pattern_reference(),
            TokenKind::LParen => {
                let start = self.peek().range.start;
                self.next();
                self.parse_graph_reference(start, GraphReferenceKind::Vertex)
            }
            TokenKind::InterpOpen => {
                let start = self.next().range.start;
                let expr = self.parse_expr()?;
                let end = self.peek().range.end;
                self.expect(token!(InterpClose), ErrorKind::UnexpectedToken)?;
                // no ast vertex for grouping, the widened range keeps diagnostics on the delimiters
                Some(Expr::new(expr.kind, self.range(start, end)))
            }
            TokenKind::Pipe => {
                let start = self.next().range.start;
                self.parse_graph_reference(start, GraphReferenceKind::Edge)
            }
            TokenKind::String(_) => {
                let range = self.peek().range;
                let value = self.expect(token!(String(value)), ErrorKind::ExpectedStringLiteral)?;
                Some(Expr::new(ExprKind::Str(value), range))
            }
            TokenKind::TemplateOpen => self.parse_template(),
            TokenKind::Number(_) => {
                let range = self.peek().range;
                let value = self.expect(token!(Number(value)), ErrorKind::ExpectedNumberLiteral)?;
                Some(Expr::new(ExprKind::Num(value), range))
            }
            TokenKind::Ident(value) => {
                let range = self.peek().range;
                if value == "true" {
                    self.next();
                    Some(Expr::new(ExprKind::Bool(true), range))
                } else if value == "false" {
                    self.next();
                    Some(Expr::new(ExprKind::Bool(false), range))
                } else if value == "null" {
                    self.next();
                    Some(Expr::new(ExprKind::Null, range))
                } else if matches!(self.peek_ahead().kind, TokenKind::LParen) {
                    let name = value.clone();
                    self.next();
                    self.next();

                    let mut args = Vec::new();
                    while !self.check(token!(RParen)) {
                        args.push(self.parse_expr()?);

                        if self.consume(token!(Comma)).is_none() {
                            break;
                        }
                    }
                    let end = self.peek().range.end;
                    self.expect(token!(RParen), ErrorKind::UnexpectedToken)?;

                    Some(Expr::new(ExprKind::Func { name, args }, self.range(range.start, end)))
                } else {
                    // any other ident starts a reference path, the modeler resolves it
                    let name = value.clone();
                    self.next();
                    Some(Expr::new(ExprKind::Ref { path: vec![name] }, range))
                }
            }
            TokenKind::LBrack => {
                let start = self.peek().range.start;
                self.next();

                if self.at_for_keyword() {
                    return self.parse_for(start, false);
                }

                let mut values = Vec::new();
                while !self.check(token!(RBrack)) {
                    let range = self.peek().range;
                    if self.consume(token!(Ellipsis)).is_some() {
                        let operand = self.parse_expr()?;
                        let range = self.range(range.start, operand.range.end);
                        values.push(Expr::new(ExprKind::Spread(Box::new(operand)), range));
                    } else {
                        values.push(self.parse_expr()?);
                    }

                    if self.consume(token!(Comma)).is_none() {
                        break;
                    }
                }
                let end = self.peek().range.end;
                self.expect(token!(RBrack), ErrorKind::UnexpectedToken)?;

                Some(Expr::new(ExprKind::Array(values), self.range(start, end)))
            }
            TokenKind::LBrace => {
                let start = self.peek().range.start;
                self.expect(token!(LBrace), ErrorKind::UnexpectedToken)?;

                if self.at_for_keyword() {
                    return self.parse_for(start, true);
                }

                let mut items = Vec::new();
                while !self.check(token!(RBrace)) {
                    if self.consume(token!(Ellipsis)).is_some() {
                        items.push(ObjectItem::Spread(self.parse_expr()?));
                    } else {
                        let range = self.peek().range;
                        // a key that is no identifier, such as "content-type", is written as a string
                        let key = match self.consume(token!(String(value))) {
                            Some(key) => key,
                            None => self.expect(token!(Ident(value)), ErrorKind::UnexpectedToken)?,
                        };

                        items.push(ObjectItem::Attr(self.parse_attr(key, range)?));
                    }

                    // fields always need commas between entries, a line break is not a separator
                    if self.consume(token!(Comma)).is_none() && !self.check(token!(RBrace)) && !self.eof() {
                        self.errors.push(Error::new(ErrorKind::ExpectedFieldComma, self.peek().range));
                    }
                }
                let end = self.peek().range.end;
                self.expect(token!(RBrace), ErrorKind::UnexpectedToken)?;

                Some(Expr::new(ExprKind::Object(items), self.range(start, end)))
            }
            _ => {
                self.errors.push(Error::new(ErrorKind::ExpectedExpression, self.peek().range));
                None
            }
        }
    }

    // for is only a keyword right after [ or {, and {for: 1} stays a field
    fn at_for_keyword(&self) -> bool {
        matches!(&self.peek().kind, TokenKind::Ident(value) if value == "for") && self.peek_ahead().kind != TokenKind::Colon
    }

    // [for x in xs : body if cond] and {for k, v in xs : key => value if cond}
    fn parse_for(&mut self, start: usize, object: bool) -> Option<Expr> {
        self.next();

        let mut bindings = vec![self.parse_for_binding()?];
        if self.consume(token!(Comma)).is_some() {
            let range = self.peek().range;
            let binding = self.parse_for_binding()?;
            if bindings.contains(&binding) {
                self.errors.push(Error::new(ErrorKind::DuplicateForBinding, range));
                return None;
            }
            bindings.push(binding);
        }

        if !matches!(&self.peek().kind, TokenKind::Ident(value) if value == "in") {
            self.errors.push(Error::new(ErrorKind::ExpectedForIn, self.peek().range));
            return None;
        }
        self.next();

        // bindings are not in scope for the collection itself
        let collection = self.parse_expr()?;
        self.expect(token!(Colon), ErrorKind::ExpectedForColon)?;

        let (key, body, cond) = self.parse_for_tail(object)?;

        let end = self.peek().range.end;
        if object {
            self.expect(token!(RBrace), ErrorKind::UnexpectedToken)?;
        } else {
            self.expect(token!(RBrack), ErrorKind::UnexpectedToken)?;
        }

        Some(Expr::new(
            ExprKind::For {
                bindings,
                collection: Box::new(collection),
                key: key.map(Box::new),
                body: Box::new(body),
                cond: cond.map(Box::new),
            },
            self.range(start, end),
        ))
    }

    fn parse_for_tail(&mut self, object: bool) -> Option<(Option<Expr>, Expr, Option<Expr>)> {
        let (key, body) = if object {
            let key = self.parse_expr()?;
            self.expect(token!(FatArrow), ErrorKind::ExpectedForArrow)?;
            (Some(key), self.parse_expr()?)
        } else {
            (None, self.parse_expr()?)
        };

        let cond = if matches!(&self.peek().kind, TokenKind::Ident(value) if value == "if") {
            self.next();
            Some(self.parse_expr()?)
        } else {
            None
        };

        Some((key, body, cond))
    }

    fn parse_for_binding(&mut self) -> Option<String> {
        let range = self.peek().range;
        let binding = self.expect(token!(Ident(value)), ErrorKind::ExpectedForBinding)?;

        if RESERVED_WORDS.contains(&binding.as_str()) {
            self.errors.push(Error::new(ErrorKind::ReservedForBinding, range));
            return None;
        }

        Some(binding)
    }

    fn check<T>(&self, matcher: impl FnOnce(&TokenKind) -> Option<T>) -> bool {
        matcher(&self.peek().kind).is_some()
    }

    fn consume<T>(&mut self, matcher: impl FnOnce(&TokenKind) -> Option<T>) -> Option<T> {
        let value = matcher(&self.peek().kind)?;
        self.next();
        Some(value)
    }

    fn expect<T>(&mut self, matcher: impl FnOnce(&TokenKind) -> Option<T>, kind: ErrorKind) -> Option<T> {
        if let Some(value) = self.consume(matcher) {
            Some(value)
        } else {
            self.errors.push(Error::new(kind, self.peek().range));
            None
        }
    }

    // helpers
    fn peek(&self) -> &Token {
        &self.tokens[self.index]
    }
    fn peek_ahead(&self) -> &Token {
        &self.tokens[(self.index + 1).min(self.tokens.len() - 1)]
    }
    fn next(&mut self) -> &Token {
        let token = &self.tokens[self.index];
        if token.kind != TokenKind::Eof {
            self.index += 1;
        }
        token
    }
    fn eof(&self) -> bool {
        matches!(self.peek().kind, TokenKind::Eof)
    }
}

// binding levels, higher binds tighter, unary and primary sit above all of these
fn bin_op(kind: &TokenKind) -> Option<(BinOp, u8)> {
    match kind {
        TokenKind::PipePipe => Some((BinOp::Or, 1)),
        TokenKind::AmpAmp => Some((BinOp::And, 2)),
        TokenKind::EqEq => Some((BinOp::Eq, 3)),
        TokenKind::NotEq => Some((BinOp::Ne, 3)),
        TokenKind::Lt => Some((BinOp::Lt, 4)),
        TokenKind::LtEq => Some((BinOp::Le, 4)),
        TokenKind::Gt => Some((BinOp::Gt, 4)),
        TokenKind::GtEq => Some((BinOp::Ge, 4)),
        TokenKind::Interval => Some((BinOp::Interval, 5)),
        TokenKind::Plus => Some((BinOp::Add, 6)),
        TokenKind::Minus => Some((BinOp::Sub, 6)),
        TokenKind::Star => Some((BinOp::Mul, 7)),
        TokenKind::Slash => Some((BinOp::Div, 7)),
        TokenKind::Percent => Some((BinOp::Rem, 7)),
        _ => None,
    }
}

pub(super) fn parse(tokens: Vec<Token>, src: &str) -> Result<GraphDocument, Diags> {
    Parser::new(tokens, src)
        .parse_graph()
        .map_err(|errors| errors.into_iter().map(Diag::from).collect())
}

pub(super) fn parse_expression(tokens: Vec<Token>, src: &str) -> Result<Expr, Diags> {
    Parser::new(tokens, src)
        .parse_expression()
        .map_err(|errors| errors.into_iter().map(Diag::from).collect())
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) struct Error {
    kind: ErrorKind,
    range: SrcRange,
}

pub(super) type Errors = Vec<Error>;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) enum ErrorKind {
    InvalidCount,
    PatternCount,
    IndexPosition,
    IndexBound,
    OldJoin,
    GraphBoundary,
    ExpectedGraphVertex,
    ExpectedGraphName,
    ExpectedGraphKind,
    ExpectedDefinitionHead,
    ExpectedStatementEnd,
    ExpectedFieldComma,
    ExpectedMemberComma,
    ReferenceBody,
    UnattachedContinuation,
    GraphIndentation,
    InlineSibling,
    SelectorDeclaration,
    ExpectedSplitEntry,
    SplitNeedsSelection,
    PatternSelection,
    PatternKind,
    UnexpectedToken,
    ExpectedIdentifier,
    PropertiesHug,
    BodySpacing,
    BodyInside,
    PatternProperty,
    PatternBody,
    InvalidPortInput,
    ExpectedStringLiteral,
    ExpectedNumberLiteral,
    ExpectedExpression,
    ExpectedAccessorField,
    ExpectedTernaryColon,
    ExpectedForBinding,
    ReservedForBinding,
    DuplicateForBinding,
    ExpectedForIn,
    ExpectedForColon,
    ExpectedForArrow,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::GraphBoundary => "an open graph path starts with an entry edge",
            Self::ExpectedGraphVertex => "expected a vertex declaration or reference",
            Self::ExpectedGraphName => "expected an identifier or plain quoted graph name",
            Self::ExpectedGraphKind => "expected a required graph kind after `:`",
            Self::ExpectedDefinitionHead => "expected a definition header such as `(name:vertex)` after `+`",
            Self::ExpectedStatementEnd => "expected `;` after a graph statement",
            Self::ExpectedMemberComma => "expected a comma between subgraph members or a closing parenthesis",
            Self::ExpectedFieldComma => "expected `,` between fields",
            Self::ReferenceBody => "a vertex reference cannot attach a body",
            Self::UnattachedContinuation => "selector or join has no split at this indentation level",
            Self::GraphIndentation => "graph continuations require spaces and aligned sibling indentation",
            Self::InlineSibling => "sibling continuations must start on separate aligned lines",
            Self::SelectorDeclaration => "a split selector must reference a vertex, not declare one",
            Self::ExpectedSplitEntry => "expected one edge step with a target in the split entry",
            Self::SplitNeedsSelection => "select a split target or add a join before continuing the path",
            Self::PatternSelection => "pattern access requires a matching vertex or edge name",
            Self::PatternKind => "expected all, any or none for a pattern",
            Self::InvalidCount => "expected a count or an ascending range of nonnegative counts",
            Self::PatternCount => "a count on a kind belongs to a pattern",
            Self::IndexPosition => "index bindings generate vertices and edges",
            Self::IndexBound => "an index binding needs inclusive integer bounds",
            Self::OldJoin => "write join inputs before the connector, as in [|edge|]=|:synchronize|=>(target)",
            Self::UnexpectedToken => "unexpected token",
            Self::PropertiesHug => "properties hug the kind with no space, as in `kind{key: value}`, and one spaced brace group is the body",
            Self::BodySpacing => "a body is separated from the properties by a space, as in `kind{key: value} {field: value}`",
            Self::BodyInside => "a vertex body goes inside the parentheses, as in `(name:kind {field: value})`",
            Self::PatternProperty => "`from` and `shortest` are properties of the quantifier, write them hugging it, as in `/:all{shortest: true} ...`",
            Self::PatternBody => "the query goes in the body after a space, as in `/:all {filter: ...} ...`, and only `from` and `shortest` hug the quantifier",
            Self::InvalidPortInput => "a port input requires from and accepts an optional wire reference",
            Self::ExpectedIdentifier => "expected identifier",
            Self::ExpectedStringLiteral => "expected string",
            Self::ExpectedNumberLiteral => "expected number",
            Self::ExpectedExpression => "expected expression",
            Self::ExpectedAccessorField => "expected field name after `.`",
            Self::ExpectedTernaryColon => "expected `:` in conditional expression",
            Self::ExpectedForBinding => "expected loop binding name after `for`",
            Self::ReservedForBinding => "loop binding name is reserved",
            Self::DuplicateForBinding => "loop binding name is already bound",
            Self::ExpectedForIn => "expected `in` in for expression",
            Self::ExpectedForColon => "expected `:` in for expression",
            Self::ExpectedForArrow => "expected `=>` after the key in an object for expression",
        })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.kind.fmt(formatter)
    }
}

impl std::error::Error for Error {}

impl Error {
    fn new(kind: ErrorKind, range: SrcRange) -> Self {
        Self { kind, range }
    }
    #[cfg(test)]
    fn kind(&self) -> ErrorKind {
        self.kind
    }
}

impl From<Error> for Diag {
    fn from(error: Error) -> Self {
        let Error { kind, range } = error;

        Diag {
            when: DiagPhase::Parsing,
            what: kind.to_string(),
            r#where: range,
        }
    }
}

// whether the last authored step, through any arms, is a split
fn ends_in_split(steps: &[GraphStep]) -> bool {
    match steps.last() {
        Some(GraphStep::Split(_)) => true,
        Some(GraphStep::Arms(arms)) => arms.last().is_some_and(|arm| ends_in_split(arm)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(src: &str) -> Result<Expr, Errors> {
        Parser::new(crate::lexing::lex(src).unwrap(), src).parse_expression()
    }

    #[track_caller]
    fn parse_value(src: &str) -> Expr {
        parse(src).unwrap()
    }

    #[track_caller]
    fn assert_error_kinds(src: &str, want: &[ErrorKind]) {
        let errors = parse(src).unwrap_err();
        let got: Vec<_> = errors.iter().map(Error::kind).collect();

        assert_eq!(got, want);
    }

    // recovery may add trailing errors, only the first one matters here
    #[track_caller]
    fn assert_first_error(src: &str, want: ErrorKind) {
        let errors = parse(src).unwrap_err();
        assert_eq!(errors[0].kind(), want);
    }

    fn item_attr(item: &ObjectItem) -> &Attr {
        match item {
            ObjectItem::Attr(attr) => attr,
            ObjectItem::Spread(_) => panic!("expected an attribute, found a spread"),
        }
    }

    fn binary(expr: &Expr) -> (BinOp, &Expr, &Expr) {
        let ExprKind::Binary { op, lhs, rhs } = &expr.kind else {
            panic!("expected a binary expression");
        };
        (*op, lhs, rhs)
    }

    fn num(expr: &Expr) -> &str {
        let ExprKind::Num(raw) = &expr.kind else {
            panic!("expected a number literal");
        };
        raw
    }

    #[test]
    fn parses_scalar_values() {
        assert!(matches!(&parse_value(r#""hi""#).kind, ExprKind::Str(value) if value == "hi"));
        assert!(matches!(&parse_value("4.5").kind, ExprKind::Num(value) if value == "4.5"));
        assert!(matches!(parse_value("true").kind, ExprKind::Bool(true)));
    }

    #[test]
    fn parses_null_and_negative_numbers() {
        assert!(matches!(parse_value("null").kind, ExprKind::Null));

        // a negative literal is unary negation
        let ExprKind::Unary {
            op: UnaryOp::Neg,
            operand,
        } = &parse_value("-0.5").kind
        else {
            panic!("expected unary negation");
        };
        assert!(matches!(&operand.kind, ExprKind::Num(value) if value == "0.5"));

        let ExprKind::Array(items) = &parse_value("[null, -1]").kind else {
            panic!("expected an array");
        };
        assert!(matches!(items[0].kind, ExprKind::Null));
        let ExprKind::Unary {
            op: UnaryOp::Neg,
            operand,
        } = &items[1].kind
        else {
            panic!("expected unary negation");
        };
        assert!(matches!(&operand.kind, ExprKind::Num(value) if value == "1"));
    }

    #[test]
    fn parses_bare_identifiers_as_references() {
        // `nil` is not a keyword literal, it parses as a reference the modeler rejects
        assert!(matches!(&parse_value("nil").kind, ExprKind::Ref { path } if path == &["nil"]));
    }

    #[test]
    fn parses_template_expressions() {
        let ExprKind::Template(parts) = &parse_value(r#""q ${trace.index}""#).kind else {
            panic!("expected a template");
        };
        assert_eq!(parts.len(), 2);
        assert!(matches!(&parts[0], TemplatePart::Lit(value) if value == "q "));
        let TemplatePart::Ref { expr, .. } = &parts[1] else {
            panic!("expected a reference hole");
        };
        assert!(matches!(&expr.kind, ExprKind::Ref { path } if path == &["trace", "index"]));

        let ExprKind::Array(tags) = &parse_value(r#"["t-${trace.index}"]"#).kind else {
            panic!("expected an array");
        };
        assert!(matches!(&tags[0].kind, ExprKind::Template(parts) if parts.len() == 2));
    }

    #[test]
    fn parses_interpolation_holes_with_indexes_and_quoted_segments() {
        let expr = parse_value(r#""v ${var.xs[repeat.index - 1]} n ${llm["Chat Completion"].output}""#);
        let ExprKind::Template(parts) = &expr.kind else {
            panic!("expected a template");
        };
        assert_eq!(parts.len(), 4);

        // ${var.xs[repeat.index - 1]} is an index whose bracket holds a full expression
        let TemplatePart::Ref { expr, .. } = &parts[1] else {
            panic!("expected a reference hole");
        };
        let ExprKind::Index { target, index } = &expr.kind else {
            panic!("expected an index");
        };
        assert!(matches!(&target.kind, ExprKind::Ref { path } if path == &["var", "xs"]));
        assert!(matches!(&index.kind, ExprKind::Binary { op: BinOp::Sub, .. }));

        // ${llm["Chat Completion"].output} is a quoted segment then a field selection
        let TemplatePart::Ref { expr, .. } = &parts[3] else {
            panic!("expected a reference hole");
        };
        let ExprKind::Index { target, index } = &expr.kind else {
            panic!("expected an index");
        };
        assert!(matches!(&index.kind, ExprKind::Str(value) if value == "output"));
        let ExprKind::Index { target, index } = &target.kind else {
            panic!("expected an index");
        };
        assert!(matches!(&target.kind, ExprKind::Ref { path } if path == &["llm"]));
        assert!(matches!(&index.kind, ExprKind::Str(value) if value == "Chat Completion"));
    }

    #[test]
    fn parses_full_expressions_in_interpolation_holes() {
        for (source, want) in [
            (r#""${upper(x)}""#, "call"),
            (r#""${a + b}""#, "binary"),
            (r#""${x ? y : z}""#, "conditional"),
        ] {
            let ExprKind::Template(parts) = parse_value(source).kind else {
                panic!("expected a template");
            };
            let TemplatePart::Ref { expr, .. } = &parts[0] else {
                panic!("expected a hole");
            };
            let got = match expr.kind {
                ExprKind::Func { .. } => "call",
                ExprKind::Binary { .. } => "binary",
                ExprKind::Cond { .. } => "conditional",
                _ => "other",
            };
            assert_eq!(got, want, "source: {source}");
        }
    }

    #[test]
    fn rejects_interpolations_without_an_expression() {
        assert_error_kinds(r#""${}""#, &[ErrorKind::ExpectedExpression]);
        assert_error_kinds(r#""${.index}""#, &[ErrorKind::ExpectedExpression]);
    }

    #[test]
    fn rejects_malformed_interpolations() {
        assert_error_kinds(r#""${trace.}""#, &[ErrorKind::ExpectedAccessorField]);
        assert_error_kinds(r#""${tr ace}""#, &[ErrorKind::UnexpectedToken]);
        assert_error_kinds(r#""${1x}""#, &[ErrorKind::UnexpectedToken]);
    }

    #[test]
    fn recovers_template_parsing_after_a_bad_hole() {
        // the bad hole drops out, the template and its later parts survive
        assert_error_kinds(
            r#""x ${a +} y ${b.}""#,
            &[ErrorKind::ExpectedExpression, ErrorKind::ExpectedAccessorField],
        );
    }

    #[test]
    fn parses_variable_references() {
        let source = "var.meta";
        let expr = parse_value(source);
        assert!(matches!(&expr.kind, ExprKind::Ref { path } if path == &["var", "meta"]));
        assert_eq!(&source[expr.range.start..expr.range.end], "var.meta");

        let ExprKind::Array(items) = &parse_value("[var.x, 1]").kind else {
            panic!("expected an array");
        };
        assert!(matches!(&items[0].kind, ExprKind::Ref { path } if path == &["var", "x"]));
    }

    #[test]
    fn parses_context_references() {
        let source = "trace.index";
        let expr = parse_value(source);
        assert!(matches!(&expr.kind, ExprKind::Ref { path } if path == &["trace", "index"]));
        assert_eq!(&source[expr.range.start..expr.range.end], "trace.index");

        let ExprKind::Object(items) = &parse_value("{turn: repeat.index + 1, of: repeat.count}").kind else {
            panic!("expected an object");
        };
        let ExprKind::Binary { lhs, .. } = &item_attr(&items[0]).value.kind else {
            panic!("expected a binary expression");
        };
        assert!(matches!(&lhs.kind, ExprKind::Ref { path } if path == &["repeat", "index"]));
        assert!(matches!(&item_attr(&items[1]).value.kind, ExprKind::Ref { path } if path == &["repeat", "count"]));
    }

    #[test]
    fn parses_loop_references_as_paths() {
        let ExprKind::For { body, .. } = &parse_value("[for trace in [1] : trace]").kind else {
            panic!("expected a for expression");
        };
        assert!(matches!(&body.kind, ExprKind::Ref { path } if path == &["trace"]));
    }

    #[test]
    fn rejects_context_references_missing_a_field() {
        assert_error_kinds("repeat.", &[ErrorKind::ExpectedAccessorField]);
    }

    #[test]
    fn parses_func_exprs() {
        let source = r#"choice("x", range(1, 2),)"#;
        let expr = parse_value(source);

        let ExprKind::Func { name, args } = &expr.kind else {
            panic!("expected a func");
        };
        assert_eq!(name, "choice");
        assert!(matches!(&args[0].kind, ExprKind::Str(value) if value == "x"));
        let ExprKind::Func { name, args } = &args[1].kind else {
            panic!("expected a nested func");
        };
        assert_eq!(name, "range");
        assert_eq!(args.len(), 2);

        assert_eq!(&source[expr.range.start..expr.range.end], source);
    }

    #[test]
    fn parses_funcs_without_args() {
        assert!(matches!(
            &parse_value("uuid()").kind,
            ExprKind::Func { name, args } if name == "uuid" && args.is_empty()
        ));
    }

    #[test]
    fn rejects_unclosed_func_args() {
        assert_error_kinds(r#"choice("x""#, &[ErrorKind::UnexpectedToken]);
    }

    #[test]
    fn rejects_incomplete_variable_references() {
        // a bare `var` parses as a reference, the modeler rejects it as unknown
        assert!(matches!(&parse_value("var").kind, ExprKind::Ref { path } if path == &["var"]));

        assert_error_kinds("var.", &[ErrorKind::ExpectedAccessorField]);
    }

    #[test]
    fn parses_chained_index_and_accessor_exprs() {
        let source = r#"var.xs[0]["k"].name"#;
        let expr = parse_value(source);

        // .name is the outermost selection
        let ExprKind::Index { target, index } = &expr.kind else {
            panic!("expected an index expression");
        };
        assert!(matches!(&index.kind, ExprKind::Str(value) if value == "name"));

        let ExprKind::Index { target, index } = &target.kind else {
            panic!("expected a nested index expression");
        };
        assert!(matches!(&index.kind, ExprKind::Str(value) if value == "k"));

        let ExprKind::Index { target, index } = &target.kind else {
            panic!("expected a nested index expression");
        };
        assert!(matches!(&index.kind, ExprKind::Num(value) if value == "0"));
        assert!(matches!(&target.kind, ExprKind::Ref { path } if path == &["var", "xs"]));

        assert_eq!(&source[expr.range.start..expr.range.end], source);
    }

    #[test]
    fn parses_expressions_as_indexes() {
        let expr = parse_value("var.xs[choice(0, 1) + 1]");

        let ExprKind::Index { index, .. } = &expr.kind else {
            panic!("expected an index expression");
        };
        assert!(matches!(index.kind, ExprKind::Binary { op: BinOp::Add, .. }));
    }

    #[test]
    fn parses_postfix_tighter_than_unary() {
        let expr = parse_value("-var.xs[0]");

        let ExprKind::Unary {
            op: UnaryOp::Neg,
            operand,
        } = &expr.kind
        else {
            panic!("expected unary negation");
        };
        assert!(matches!(operand.kind, ExprKind::Index { .. }));
    }

    #[test]
    fn parses_indexes_on_literals_and_calls() {
        assert!(matches!(parse_value("[1, 2][0]").kind, ExprKind::Index { .. }));
        assert!(matches!(parse_value("{a: 1}.a").kind, ExprKind::Index { .. }));
        assert!(matches!(parse_value("choice([1], [2])[0]").kind, ExprKind::Index { .. }));
        assert!(matches!(parse_value("${var.xs}[0]").kind, ExprKind::Index { .. }));
    }

    #[test]
    fn rejects_unterminated_index_exprs() {
        assert_error_kinds("var.xs[0", &[ErrorKind::UnexpectedToken]);
    }

    #[test]
    fn rejects_accessors_without_a_field_name() {
        assert_error_kinds("var.xs.", &[ErrorKind::ExpectedAccessorField]);
        // a pipe after a dot selects a graph member by name, not by index
        assert_first_error("var.xs.|0|", ErrorKind::ExpectedGraphName);
    }

    #[test]
    fn parses_arrays_with_optional_trailing_comma() {
        let ExprKind::Array(empty) = &parse_value("[ ]").kind else {
            panic!("expected an array");
        };
        assert!(empty.is_empty());

        let ExprKind::Array(tags) = &parse_value(r#"["x", "y",]"#).kind else {
            panic!("expected an array");
        };
        assert_eq!(tags.len(), 2);
    }

    #[test]
    fn parses_objects() {
        let ExprKind::Object(empty) = &parse_value("{}").kind else {
            panic!("expected an object");
        };
        assert!(empty.is_empty());

        let ExprKind::Object(meta) = &parse_value(r#"{model: "gpt", nested: {x: 1}}"#).kind else {
            panic!("expected an object");
        };
        assert_eq!(meta.len(), 2);
        assert_eq!(item_attr(&meta[0]).key, "model");
        assert!(matches!(&item_attr(&meta[1]).value.kind, ExprKind::Object(nested) if nested.len() == 1));
    }

    #[test]
    fn separates_object_items_with_commas() {
        for source in ["{a: 1, b: 2}", "{a: 1, b: 2,}", "{\n a: 1,\n b: 2\n}"] {
            let expr = parse_value(source);
            let ExprKind::Object(items) = &expr.kind else {
                panic!("expected an object");
            };
            assert_eq!(items.len(), 2, "source: {source}");
        }
    }

    #[test]
    fn rejects_object_items_without_a_comma() {
        assert_error_kinds("{a: 1 b: 2}", &[ErrorKind::ExpectedFieldComma]);
        assert_error_kinds("{...var.meta b: 2}", &[ErrorKind::ExpectedFieldComma]);
        // a line break is not a separator
        assert_error_kinds("{\n a: 1\n b: 2\n}", &[ErrorKind::ExpectedFieldComma]);
    }

    #[test]
    fn rejects_a_field_missing_its_value() {
        assert_first_error("{a: }", ErrorKind::ExpectedExpression);
    }

    #[test]
    fn rejects_unclosed_arrays_and_objects() {
        assert_error_kinds(r#"["x""#, &[ErrorKind::UnexpectedToken]);
        assert_error_kinds("{x: 1", &[ErrorKind::UnexpectedToken]);
    }

    #[test]
    fn parses_multiplication_tighter_than_addition() {
        let expr = parse_value("1 + 2 * 3");

        let (op, lhs, rhs) = binary(&expr);
        assert_eq!(op, BinOp::Add);
        assert_eq!(num(lhs), "1");
        let (op, lhs, rhs) = binary(rhs);
        assert_eq!(op, BinOp::Mul);
        assert_eq!((num(lhs), num(rhs)), ("2", "3"));
    }

    #[test]
    fn parses_groups_over_precedence_and_widens_the_range() {
        let source = "${1 + 2} * 3";
        let expr = parse_value(source);

        let (op, lhs, rhs) = binary(&expr);
        assert_eq!(op, BinOp::Mul);
        assert_eq!(num(rhs), "3");
        let (op, _, _) = binary(lhs);
        assert_eq!(op, BinOp::Add);
        // grouped expr keeps the delimiters in its range
        assert_eq!(&source[lhs.range.start..lhs.range.end], "${1 + 2}");
    }

    #[test]
    fn parses_left_associative_chains() {
        let expr = parse_value("10 - 2 - 3");

        let (op, lhs, rhs) = binary(&expr);
        assert_eq!(op, BinOp::Sub);
        assert_eq!(num(rhs), "3");
        let (op, lhs, rhs) = binary(lhs);
        assert_eq!(op, BinOp::Sub);
        assert_eq!((num(lhs), num(rhs)), ("10", "2"));
    }

    #[test]
    fn parses_comparisons_left_associative() {
        let expr = parse_value("1 < 2 < 3");

        let (op, lhs, rhs) = binary(&expr);
        assert_eq!(op, BinOp::Lt);
        assert_eq!(num(rhs), "3");
        let (op, _, _) = binary(lhs);
        assert_eq!(op, BinOp::Lt);
    }

    #[test]
    fn parses_logical_looser_than_comparison() {
        let expr = parse_value("1 < 2 && true || false");

        let (op, lhs, _) = binary(&expr);
        assert_eq!(op, BinOp::Or);
        let (op, lhs, rhs) = binary(lhs);
        assert_eq!(op, BinOp::And);
        assert!(matches!(rhs.kind, ExprKind::Bool(true)));
        let (op, _, _) = binary(lhs);
        assert_eq!(op, BinOp::Lt);
    }

    #[test]
    fn parses_unary_binding_tighter_than_binary() {
        let expr = parse_value("-1 + 2");

        let (op, lhs, rhs) = binary(&expr);
        assert_eq!(op, BinOp::Add);
        assert_eq!(num(rhs), "2");
        let ExprKind::Unary {
            op: UnaryOp::Neg,
            operand,
        } = &lhs.kind
        else {
            panic!("expected unary negation");
        };
        assert_eq!(num(operand), "1");

        let expr = parse_value("!true && false");
        let (op, lhs, _) = binary(&expr);
        assert_eq!(op, BinOp::And);
        assert!(matches!(lhs.kind, ExprKind::Unary { op: UnaryOp::Not, .. }));
    }

    #[test]
    fn parses_stacked_unary_operators() {
        let expr = parse_value("--5");
        let ExprKind::Unary {
            op: UnaryOp::Neg,
            operand,
        } = &expr.kind
        else {
            panic!("expected unary negation");
        };
        assert!(matches!(operand.kind, ExprKind::Unary { op: UnaryOp::Neg, .. }));

        let expr = parse_value("!!true");
        let ExprKind::Unary {
            op: UnaryOp::Not,
            operand,
        } = &expr.kind
        else {
            panic!("expected unary not");
        };
        assert!(matches!(operand.kind, ExprKind::Unary { op: UnaryOp::Not, .. }));
    }

    #[test]
    fn parses_ternaries_right_associative() {
        let expr = parse_value("true ? 1 : false ? 2 : 3");

        let ExprKind::Cond { cond, then, otherwise } = &expr.kind else {
            panic!("expected a conditional");
        };
        assert!(matches!(cond.kind, ExprKind::Bool(true)));
        assert_eq!(num(then), "1");
        assert!(matches!(otherwise.kind, ExprKind::Cond { .. }));
    }

    #[test]
    fn parses_a_ternary_nested_in_the_then_branch() {
        let expr = parse_value("true ? false ? 1 : 2 : 3");

        let ExprKind::Cond { then, otherwise, .. } = &expr.kind else {
            panic!("expected a conditional");
        };
        assert!(matches!(then.kind, ExprKind::Cond { .. }));
        assert_eq!(num(otherwise), "3");
    }

    #[test]
    fn parses_operators_inside_arrays_args_and_objects() {
        let expr = parse_value("[1 + 2]");
        let ExprKind::Array(items) = &expr.kind else {
            panic!("expected an array");
        };
        assert_eq!(items.len(), 1);
        assert!(matches!(items[0].kind, ExprKind::Binary { op: BinOp::Add, .. }));

        let expr = parse_value("choice(1 + 2, true ? 1 : 2)");
        let ExprKind::Func { args, .. } = &expr.kind else {
            panic!("expected a function call");
        };
        assert_eq!(args.len(), 2);
        assert!(matches!(args[0].kind, ExprKind::Binary { .. }));
        assert!(matches!(args[1].kind, ExprKind::Cond { .. }));

        let expr = parse_value("{a: 1 + 2, b: 3}");
        let ExprKind::Object(items) = &expr.kind else {
            panic!("expected an object");
        };
        assert_eq!(items.len(), 2);
        assert!(matches!(item_attr(&items[0]).value.kind, ExprKind::Binary { .. }));
    }

    #[test]
    fn parses_a_missing_comma_between_numbers_as_subtraction() {
        // [1 -2] is subtraction, not two items
        let expr = parse_value("[1 -2]");
        let ExprKind::Array(items) = &expr.kind else {
            panic!("expected an array");
        };
        assert_eq!(items.len(), 1);
        assert!(matches!(items[0].kind, ExprKind::Binary { op: BinOp::Sub, .. }));
    }

    #[test]
    fn parses_slices_with_optional_bounds() {
        let source = "var.xs[1:3]";
        let expr = parse_value(source);

        let ExprKind::Slice { target, start, end } = &expr.kind else {
            panic!("expected a slice expression");
        };
        assert!(matches!(&target.kind, ExprKind::Ref { path } if path == &["var", "xs"]));
        assert!(matches!(&start.as_ref().unwrap().kind, ExprKind::Num(value) if value == "1"));
        assert!(matches!(&end.as_ref().unwrap().kind, ExprKind::Num(value) if value == "3"));
        assert_eq!(&source[expr.range.start..expr.range.end], source);

        let ExprKind::Slice { start, end, .. } = parse_value("var.xs[:2]").kind else {
            panic!("expected a slice expression");
        };
        assert!(start.is_none() && end.is_some());

        let ExprKind::Slice { start, end, .. } = parse_value("var.xs[1:]").kind else {
            panic!("expected a slice expression");
        };
        assert!(start.is_some() && end.is_none());

        let ExprKind::Slice { start, end, .. } = parse_value("var.xs[:]").kind else {
            panic!("expected a slice expression");
        };
        assert!(start.is_none() && end.is_none());
    }

    #[test]
    fn parses_slices_with_expression_bounds_and_chains_them() {
        let ExprKind::Slice { start, .. } = parse_value("var.xs[1 + 1:]").kind else {
            panic!("expected a slice expression");
        };
        assert!(matches!(start.unwrap().kind, ExprKind::Binary { op: BinOp::Add, .. }));

        // a full ternary in brackets stays an index, its colon belongs to the ternary
        assert!(matches!(parse_value("var.xs[true ? 0 : 1]").kind, ExprKind::Index { .. }));

        // slices chain like indexes
        let ExprKind::Slice { target, .. } = parse_value("var.xs[1:][0:2]").kind else {
            panic!("expected a slice expression");
        };
        assert!(matches!(target.kind, ExprKind::Slice { .. }));
    }

    #[test]
    fn rejects_unterminated_slices() {
        assert_error_kinds("var.xs[1:", &[ErrorKind::ExpectedExpression]);
        assert_error_kinds("var.xs[:", &[ErrorKind::ExpectedExpression]);
    }

    #[test]
    fn parses_spread_elements_in_arrays() {
        let source = "[1, ...var.xs, 2]";
        let expr = parse_value(source);

        let ExprKind::Array(values) = &expr.kind else {
            panic!("expected an array");
        };
        assert_eq!(values.len(), 3);
        let ExprKind::Spread(operand) = &values[1].kind else {
            panic!("expected a spread element");
        };
        assert!(matches!(&operand.kind, ExprKind::Ref { path } if path == &["var", "xs"]));
        let range = values[1].range;
        assert_eq!(&source[range.start..range.end], "...var.xs");
    }

    #[test]
    fn parses_spread_items_in_objects() {
        let expr = parse_value("{a: 1, ...var.meta, b: 2}");

        let ExprKind::Object(items) = &expr.kind else {
            panic!("expected an object");
        };
        assert_eq!(items.len(), 3);
        assert!(matches!(&items[0], ObjectItem::Attr(attr) if attr.key == "a"));
        assert!(
            matches!(&items[1], ObjectItem::Spread(operand) if matches!(&operand.kind, ExprKind::Ref { path } if path == &["var", "meta"]))
        );
        assert!(matches!(&items[2], ObjectItem::Attr(attr) if attr.key == "b"));
    }

    #[test]
    fn rejects_spreads_without_an_operand() {
        assert_first_error("[...]", ErrorKind::ExpectedExpression);
    }

    #[test]
    fn parses_array_for_exprs() {
        let source = "[for x in var.xs : x * 2]";
        let expr = parse_value(source);

        let ExprKind::For {
            bindings,
            collection,
            key,
            body,
            cond,
        } = &expr.kind
        else {
            panic!("expected a for expression");
        };
        assert_eq!(bindings, &["x".to_owned()]);
        assert!(matches!(&collection.kind, ExprKind::Ref { path } if path == &["var", "xs"]));
        assert!(key.is_none() && cond.is_none());

        let ExprKind::Binary { lhs, .. } = &body.kind else {
            panic!("expected a binary body");
        };
        assert!(matches!(&lhs.kind, ExprKind::Ref { path } if path == &["x"]));

        assert_eq!(&source[expr.range.start..expr.range.end], source);
    }

    #[test]
    fn parses_for_exprs_with_two_bindings_and_a_filter() {
        let expr = parse_value("[for i, x in var.xs : x if i > 0]");

        let ExprKind::For { bindings, cond, .. } = &expr.kind else {
            panic!("expected a for expression");
        };
        assert_eq!(bindings, &["i".to_owned(), "x".to_owned()]);
        assert!(matches!(cond.as_ref().unwrap().kind, ExprKind::Binary { op: BinOp::Gt, .. }));
    }

    #[test]
    fn parses_object_for_exprs() {
        let expr = parse_value("{for k, v in var.meta : k => v}");

        let ExprKind::For { bindings, key, body, .. } = &expr.kind else {
            panic!("expected a for expression");
        };
        assert_eq!(bindings, &["k".to_owned(), "v".to_owned()]);
        assert!(matches!(&key.as_ref().unwrap().kind, ExprKind::Ref { path } if path == &["k"]));
        assert!(matches!(&body.kind, ExprKind::Ref { path } if path == &["v"]));
    }

    #[test]
    fn parses_nested_for_exprs_with_shadowing_scopes() {
        let expr = parse_value("[for x in var.xs : [for y in x : y]]");

        let ExprKind::For { body, .. } = &expr.kind else {
            panic!("expected a for expression");
        };
        let ExprKind::For { collection, body, .. } = &body.kind else {
            panic!("expected a nested for expression");
        };
        assert!(matches!(&collection.kind, ExprKind::Ref { path } if path == &["x"]));
        assert!(matches!(&body.kind, ExprKind::Ref { path } if path == &["y"]));
    }

    #[test]
    fn keeps_for_as_an_object_key_outside_comprehensions() {
        let expr = parse_value("{for: 1}");

        let ExprKind::Object(items) = &expr.kind else {
            panic!("expected an object");
        };
        assert!(matches!(&items[0], ObjectItem::Attr(attr) if attr.key == "for"));
    }

    #[test]
    fn parses_out_of_scope_refs_for_the_modeler_to_reject() {
        // x is out of scope in the collection and after the for expr, but scoping
        // is the modeler's concern, both parse as plain references
        assert!(parse("[for x in x : x]").is_ok());
        assert!(parse("[[for x in var.xs : x], x]").is_ok());
    }

    #[test]
    fn rejects_malformed_for_exprs() {
        // a missing binding lands on `in`, which reads as a reserved binding name
        assert_first_error("[for in var.xs : 1]", ErrorKind::ReservedForBinding);
        assert_first_error("[for x var.xs : x]", ErrorKind::ExpectedForIn);
        assert_first_error("[for x in var.xs x]", ErrorKind::ExpectedForColon);
        assert_first_error("{for k in var.m : k}", ErrorKind::ExpectedForArrow);
        assert_first_error("[for self in var.xs : 1]", ErrorKind::ReservedForBinding);
        assert_first_error("[for x, x in var.xs : x]", ErrorKind::DuplicateForBinding);
    }

    #[test]
    fn rejects_a_binary_missing_its_right_operand() {
        assert_error_kinds("1 +", &[ErrorKind::ExpectedExpression]);
    }

    #[test]
    fn rejects_a_ternary_missing_its_colon() {
        assert_error_kinds("true ? 1", &[ErrorKind::ExpectedTernaryColon]);
    }

    #[test]
    fn rejects_an_unclosed_group() {
        // the lexer pairs group delimiters, so the parser never sees an open one
        assert!(crate::lexing::lex("${1 + 2").is_err());
    }
}
