//! ブロック・文の降下および `for .. in` 脱糖。

use super::{LowerCtx, is_irrefutable_struct_pat};
use crate::{BinaryOp, BuiltinCall, HirBlock, HirExpr, HirExprKind, HirStmt, HirType, HirTypeKind};
use hibana_span::{R, Span};
use hibana_syntax::lexer::SyntaxContext;
use hibana_syntax::{Block, ForIter, Stmt};

impl LowerCtx {
    pub(crate) fn lower_block(&mut self, block: &Block) -> R<HirBlock> {
        self.push_scope();
        let mut stmts = Vec::with_capacity(block.stmts.len());
        for s in &block.stmts {
            self.lower_stmt_into(s, &mut stmts)?;
        }
        let tail = match &block.tail {
            Some(t) => Some(Box::new(self.lower_expr(t)?)),
            None => None,
        };
        self.pop_scope();
        Ok(HirBlock {
            stmts,
            tail,
            span: block.span,
        })
    }

    pub(crate) fn lower_stmt_into(&mut self, stmt: &Stmt, out: &mut Vec<HirStmt>) -> R<()> {
        match stmt {
            Stmt::Let {
                name,
                ctx,
                mutable,
                ty,
                init,
                span,
            } => {
                let hty = match ty {
                    Some(t) => Some(self.lower_type(t)?),
                    None => None,
                };
                let hinit = self.lower_expr(init)?;
                let id = self.bind_local(name.clone(), *ctx, *mutable);
                out.push(HirStmt::Let {
                    id,
                    name: name.clone(),
                    mutable: *mutable,
                    ty: hty,
                    init: hinit,
                    span: *span,
                });
            }
            Stmt::LetPat { pat, init, span } => {
                let hinit = self.lower_expr(init)?;
                let hpat = self.lower_pat(pat, true)?;
                if !is_irrefutable_struct_pat(&hpat) {
                    return self.err(
                        "let のパターン分解には構造体パターン（または変数束縛）のみ使えます",
                        pat.span,
                    );
                }
                out.push(HirStmt::LetPat {
                    pat: hpat,
                    init: hinit,
                    span: *span,
                });
            }
            Stmt::Assign {
                name,
                ctx,
                value,
                span,
            } => {
                let Some((id, mutable)) = self.lookup_local(name, *ctx) else {
                    return self.err(format!("未定義の変数: {name}"), *span);
                };
                if !mutable {
                    return self.err(format!("書き換えできない変数への代入: {name}"), *span);
                }
                let hval = self.lower_expr(value)?;
                out.push(HirStmt::Assign {
                    target: id,
                    name: name.clone(),
                    value: hval,
                    span: *span,
                });
            }
            Stmt::While { cond, body, span } => {
                let hcond = self.lower_expr(cond)?;
                let hbody = self.lower_block(body)?;
                out.push(HirStmt::While {
                    cond: hcond,
                    body: hbody,
                    span: *span,
                });
            }
            Stmt::For {
                var,
                ctx,
                iter,
                body,
                span,
            } => {
                self.desugar_for(var, *ctx, iter, body, *span, out)?;
            }
            Stmt::Break { span } => out.push(HirStmt::Break { span: *span }),
            Stmt::Continue { span } => out.push(HirStmt::Continue { span: *span }),
            Stmt::Return { value, span } => {
                let hval = match value {
                    Some(v) => Some(self.lower_expr(v)?),
                    None => None,
                };
                out.push(HirStmt::Return {
                    value: hval,
                    span: *span,
                });
            }
            Stmt::Expr(e) => out.push(HirStmt::Expr(self.lower_expr(e)?)),
        }
        Ok(())
    }

    /// `for` ループを `let` + `while` に脱糖する。
    /// - `for i in a..b`: 両端を一度ずつ評価し、`$for_start <= $for_i < $for_end` の下界を細分化型で Z3 へ伝播する！
    /// - `for x in xs`: `Vec<T>` の要素 `x` の型（細分化述語を含む `T`）がそのまま `let x = $for_vec[$for_i]` に伝わる！
    fn desugar_for(
        &mut self,
        var: &str,
        var_ctx: SyntaxContext,
        iter: &ForIter,
        body: &Block,
        span: Span,
        out: &mut Vec<HirStmt>,
    ) -> R<()> {
        match iter {
            ForIter::Range { start, end } => {
                let hstart = self.lower_expr(start)?;
                let hend = self.lower_expr(end)?;
                let iter_span = hstart.span.merge(hend.span);
                let start_id = self.fresh_local();
                let idx_id = self.fresh_local();
                let end_id = self.fresh_local();
                let b_k = self.fresh_local();
                let idx_ty = HirType {
                    kind: HirTypeKind::Refine {
                        base: Box::new(HirType {
                            kind: HirTypeKind::Int,
                            span,
                        }),
                        binder: b_k,
                        binder_name: "k".into(),
                        pred: Box::new(HirExpr {
                            kind: HirExprKind::Binary {
                                op: BinaryOp::Ge,
                                lhs: Box::new(HirExpr {
                                    kind: HirExprKind::Local(b_k),
                                    span,
                                }),
                                rhs: Box::new(HirExpr {
                                    kind: HirExprKind::Local(start_id),
                                    span,
                                }),
                            },
                            span,
                        }),
                    },
                    span,
                };
                let b_v = self.fresh_local();
                let var_ty = HirType {
                    kind: HirTypeKind::Refine {
                        base: Box::new(HirType {
                            kind: HirTypeKind::Int,
                            span,
                        }),
                        binder: b_v,
                        binder_name: var.to_string(),
                        pred: Box::new(HirExpr {
                            kind: HirExprKind::Binary {
                                op: BinaryOp::And,
                                lhs: Box::new(HirExpr {
                                    kind: HirExprKind::Binary {
                                        op: BinaryOp::Ge,
                                        lhs: Box::new(HirExpr {
                                            kind: HirExprKind::Local(b_v),
                                            span,
                                        }),
                                        rhs: Box::new(HirExpr {
                                            kind: HirExprKind::Local(start_id),
                                            span,
                                        }),
                                    },
                                    span,
                                }),
                                rhs: Box::new(HirExpr {
                                    kind: HirExprKind::Binary {
                                        op: BinaryOp::Lt,
                                        lhs: Box::new(HirExpr {
                                            kind: HirExprKind::Local(b_v),
                                            span,
                                        }),
                                        rhs: Box::new(HirExpr {
                                            kind: HirExprKind::Local(end_id),
                                            span,
                                        }),
                                    },
                                    span,
                                }),
                            },
                            span,
                        }),
                    },
                    span: iter_span,
                };
                out.push(HirStmt::Let {
                    id: start_id,
                    name: "$for_start".into(),
                    mutable: false,
                    ty: None,
                    init: hstart,
                    span,
                });
                out.push(HirStmt::Let {
                    id: end_id,
                    name: "$for_end".into(),
                    mutable: false,
                    ty: None,
                    init: hend,
                    span,
                });
                out.push(HirStmt::Let {
                    id: idx_id,
                    name: "$for_i".into(),
                    mutable: true,
                    ty: Some(idx_ty),
                    init: HirExpr {
                        kind: HirExprKind::Local(start_id),
                        span,
                    },
                    span,
                });

                self.push_scope();
                let var_id = self.bind_local(var.to_string(), var_ctx, false);
                let mut loop_stmts = vec![
                    HirStmt::Let {
                        id: var_id,
                        name: var.to_string(),
                        mutable: false,
                        ty: Some(var_ty),
                        init: HirExpr {
                            kind: HirExprKind::Local(idx_id),
                            span: iter_span,
                        },
                        span,
                    },
                    HirStmt::Assign {
                        target: idx_id,
                        name: "$for_i".into(),
                        value: HirExpr {
                            kind: HirExprKind::Binary {
                                op: BinaryOp::Add,
                                lhs: Box::new(HirExpr {
                                    kind: HirExprKind::Local(idx_id),
                                    span,
                                }),
                                rhs: Box::new(HirExpr {
                                    kind: HirExprKind::Int(1),
                                    span,
                                }),
                            },
                            span,
                        },
                        span,
                    },
                ];
                for s in &body.stmts {
                    self.lower_stmt_into(s, &mut loop_stmts)?;
                }
                if let Some(t) = &body.tail {
                    loop_stmts.push(HirStmt::Expr(self.lower_expr(t)?));
                }
                self.pop_scope();

                let cond = HirExpr {
                    kind: HirExprKind::Binary {
                        op: BinaryOp::Lt,
                        lhs: Box::new(HirExpr {
                            kind: HirExprKind::Local(idx_id),
                            span,
                        }),
                        rhs: Box::new(HirExpr {
                            kind: HirExprKind::Local(end_id),
                            span,
                        }),
                    },
                    span,
                };
                out.push(HirStmt::While {
                    cond,
                    body: HirBlock {
                        stmts: loop_stmts,
                        tail: None,
                        span: body.span,
                    },
                    span,
                });
            }
            ForIter::Collection(coll) => {
                let hcoll = self.lower_expr(coll)?;
                let iter_span = hcoll.span;
                let vec_id = self.fresh_local();
                let idx_id = self.fresh_local();
                let refine_b = self.fresh_local();
                let non_neg_ty = HirType {
                    kind: HirTypeKind::Refine {
                        base: Box::new(HirType {
                            kind: HirTypeKind::Int,
                            span,
                        }),
                        binder: refine_b,
                        binder_name: "k".into(),
                        pred: Box::new(HirExpr {
                            kind: HirExprKind::Binary {
                                op: BinaryOp::Ge,
                                lhs: Box::new(HirExpr {
                                    kind: HirExprKind::Local(refine_b),
                                    span,
                                }),
                                rhs: Box::new(HirExpr {
                                    kind: HirExprKind::Int(0),
                                    span,
                                }),
                            },
                            span,
                        }),
                    },
                    span,
                };
                out.push(HirStmt::Let {
                    id: vec_id,
                    name: "$for_vec".into(),
                    mutable: false,
                    ty: None,
                    init: hcoll,
                    span,
                });
                out.push(HirStmt::Let {
                    id: idx_id,
                    name: "$for_i".into(),
                    mutable: true,
                    ty: Some(non_neg_ty),
                    init: HirExpr {
                        kind: HirExprKind::Int(0),
                        span,
                    },
                    span,
                });

                self.push_scope();
                let var_id = self.bind_local(var.to_string(), var_ctx, false);
                let mut loop_stmts = vec![
                    HirStmt::Let {
                        id: var_id,
                        name: var.to_string(),
                        mutable: false,
                        ty: None,
                        init: HirExpr {
                            kind: HirExprKind::Index {
                                base: Box::new(HirExpr {
                                    kind: HirExprKind::Local(vec_id),
                                    span,
                                }),
                                index: Box::new(HirExpr {
                                    kind: HirExprKind::Local(idx_id),
                                    span,
                                }),
                            },
                            span: iter_span,
                        },
                        span,
                    },
                    HirStmt::Assign {
                        target: idx_id,
                        name: "$for_i".into(),
                        value: HirExpr {
                            kind: HirExprKind::Binary {
                                op: BinaryOp::Add,
                                lhs: Box::new(HirExpr {
                                    kind: HirExprKind::Local(idx_id),
                                    span,
                                }),
                                rhs: Box::new(HirExpr {
                                    kind: HirExprKind::Int(1),
                                    span,
                                }),
                            },
                            span,
                        },
                        span,
                    },
                ];
                for s in &body.stmts {
                    self.lower_stmt_into(s, &mut loop_stmts)?;
                }
                if let Some(t) = &body.tail {
                    loop_stmts.push(HirStmt::Expr(self.lower_expr(t)?));
                }
                self.pop_scope();

                let cond = HirExpr {
                    kind: HirExprKind::Binary {
                        op: BinaryOp::Lt,
                        lhs: Box::new(HirExpr {
                            kind: HirExprKind::Local(idx_id),
                            span,
                        }),
                        rhs: Box::new(HirExpr {
                            kind: HirExprKind::CallBuiltin {
                                builtin: BuiltinCall::Len,
                                args: vec![HirExpr {
                                    kind: HirExprKind::Local(vec_id),
                                    span,
                                }],
                            },
                            span,
                        }),
                    },
                    span,
                };
                out.push(HirStmt::While {
                    cond,
                    body: HirBlock {
                        stmts: loop_stmts,
                        tail: None,
                        span: body.span,
                    },
                    span,
                });
            }
        }
        Ok(())
    }
}
