//! Any methods share the ordinary call, argument-check and continuation paths.
use super::*;

#[cfg_attr(target_arch = "wasm32", inline(never))]
pub(super) fn blocks(
    blocks: &mut Vec<Vec<Instruction>>,
    metadata: &mut Vec<BlockMetadata>,
) -> BTreeMap<(Arc<str>, Arc<str>), usize> {
    let source = crate::stdlib_sources::base();
    let signature = "external function ifNonNull<Result>(transform: (this) -> Result): Result?";
    let start = source.text.find(signature).unwrap();
    let type_start = start + signature.find("(this) -> Result").unwrap();
    let ret_start = start + signature.find("Result?").unwrap();
    let block = blocks.len();
    let result_param = TypeCheck::MethodParameter {
        block,
        index: 0,
        name: "Result".into(),
        span: Span::new(ret_start, ret_start + "Result".len()),
    };
    let ret_ty = TypeCheck::Nullable(Box::new(result_param));
    blocks.push(vec![
        Instruction::LoadLocal(0),
        Instruction::CheckType(Box::new(TypeCheck::Function {
            parameters: Some(vec![TypeCheck::NonNull]),
            result: Box::new(TypeCheck::Unknown),
            syntax: true,
            parameterized: true,
        })),
        Instruction::Primitive(primitives::Operation::IfNonNull),
        Instruction::CheckTypeIfGenericArgs(Box::new(ret_ty)),
        Instruction::Return,
    ]);
    metadata.push(BlockMetadata {
        source: Some(source),
        member: "#Any.ifNonNull".into(),
        declaration: Some(Span::new(start, start + signature.len())),
        spans: vec![
            None,
            Some(Span::new(type_start, type_start + "(this) -> Result".len())),
            None,
            Some(Span::new(ret_start, ret_start + "Result?".len())),
            None,
        ],
        type_parameter_count: 1,
        ..Default::default()
    });
    BTreeMap::from([(("Any".into(), "ifNonNull".into()), block)])
}

/// Declaration owned by an inherited Any call target implemented natively.
/// Arity is checked after authored arguments, before entering the method body.
pub(super) fn native_declaration(name: &str) -> Option<RuntimeFrame> {
    let (method, signature) = match name {
        "getClass" => ("getClass", "external function getClass(): Class<this>"),
        "objectToString" | "scalarToString" => ("toString", "external function toString(): String"),
        _ => return None,
    };
    let source = crate::stdlib_sources::base();
    let start = source.text.find(signature).unwrap();
    Some(RuntimeFrame {
        source: Some(source),
        span: Span::new(start, start + signature.len()),
        member: PklString::from("#Any.").concat(&PklString::from(method)),
        anonymous: false,
    })
}

impl Vm {
    pub(super) fn non_const_method_error(name: impl Into<PklString>) -> RuntimeError {
        let name = name.into();
        let mut error = RuntimeError::new(
            ErrorKind::Type,
            PklString::from("Cannot call method `")
                .concat(&name)
                .concat(&"` from here because it is not `const`.".into()),
        );
        error.hint = Some(
            PklString::from("To fix, do either of:\n1. Add modifier `const` to method `")
                .concat(&name)
                .concat(
                    &"`\n2. Self-import this module, and reference this method from the import."
                        .into(),
                ),
        );
        error
    }

    pub(super) fn any_method(&mut self, receiver: Value) {
        let block = self.program.primitive_methods.expect("Any", "ifNonNull");
        let id = self.heap.allocate(Object {
            function: Some(Function {
                block,
                arity: 1,
                method: true,
                captured_this: Some(receiver),
            }),
            ..Default::default()
        });
        self.stack.push(Value::Function(id));
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn any_member(&mut self, receiver: &Value, name: &PklString, method: bool) -> bool {
        // Objects must search their ordinary method ancestry first. This also
        // preserves the distinct lookup origins of local and super calls.
        if method && name == "getClass" && !matches!(receiver, Value::Object(_) | Value::Class(_)) {
            // Lambdas capture custom this as their ordinary receiver. Both
            // explicit and implicit calls must dispatch Any.getClass on that
            // value, rather than trying to resolve a scalar object's member.
            let function = self.native_reference_method(receiver.clone(), "getClass");
            self.stack.push(function);
            return true;
        }
        if method && name == "ifNonNull" && !matches!(receiver, Value::Object(_)) {
            self.any_method(receiver.clone());
            return true;
        }
        false
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn if_non_null(&mut self, receiver: Value) -> Result<(), RuntimeError> {
        let Value::Function(function) = self.pop()? else {
            return Err(invalid("checked ifNonNull function"));
        };
        if receiver.is_null() {
            // VmNull returns itself, retaining an attached amendment default.
            // Argument evaluation and the Function1 check have already run.
            self.stack.push(receiver);
            Ok(())
        } else {
            self.invoke_function(function, vec![receiver], false)
        }
    }
}
