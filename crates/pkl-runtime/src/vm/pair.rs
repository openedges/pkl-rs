//! Immutable Pair components are traced and evaluated by the common VM tasks.
use super::*;
pub(super) fn constructor_block(
    blocks: &mut Vec<Vec<Instruction>>,
    metadata: &mut Vec<BlockMetadata>,
) -> usize {
    let source = crate::stdlib_sources::base();
    let declaration = "external const function Pair";
    let start = source.text.find(declaration).expect("Pair constructor");
    let end = start + source.text.entire().range(start..).find("\n").unwrap();
    let header = &source.text.entire().range(start..end);
    let first_offset = header.find("first: First").expect("Pair first param") + "first: ".len();
    let second_offset =
        header.find("second: Second").expect("Pair second param") + "second: ".len();
    let first_span = Span::new(start + first_offset, start + first_offset + "First".len());
    let second_span = Span::new(
        start + second_offset,
        start + second_offset + "Second".len(),
    );
    let block = blocks.len();
    let first_ty = TypeCheck::MethodParameter {
        block,
        index: 0,
        name: "First".into(),
        span: first_span,
    };
    let second_ty = TypeCheck::MethodParameter {
        block,
        index: 1,
        name: "Second".into(),
        span: second_span,
    };
    blocks.push(vec![
        Instruction::LoadLocal(1),
        Instruction::BindLocal {
            depth: Some(1),
            ty: Box::new(first_ty.clone()),
        },
        Instruction::LoadLocal(0),
        Instruction::BindLocal {
            depth: Some(0),
            ty: Box::new(second_ty.clone()),
        },
        Instruction::LoadLocal(1),
        Instruction::LoadLocal(0),
        Instruction::MakePair,
        Instruction::Return,
    ]);
    metadata.push(BlockMetadata {
        source: Some(source),
        member: "#Pair".into(),
        declaration: Some(Span::new(start, end)),
        spans: vec![
            None,
            Some(first_span),
            None,
            Some(second_span),
            None,
            None,
            None,
            None,
        ],
        type_parameter_count: 2,
        method_parameter_types: vec![first_ty, second_ty],
        ..Default::default()
    });
    block
}
impl Vm {
    pub(super) fn make_pair(&mut self, first: Value, second: Value) -> Value {
        let parent = self
            .builtin_class(TypeCheck::Pair {
                arguments: Vec::new(),
            })
            .heap_id()
            .expect("Pair class");
        let class = parent;
        let parent = self.heap.get_class(class).expect("builtin class").prototype;
        Value::Object(self.heap.allocate(Object {
            cold: Some(Box::new(crate::heap::ObjectCold {
                pair: Some(Box::new([first, second])),
                ..crate::heap::ObjectCold::default()
            })),
            parent: Some(parent),
            instance_class: Some(class),
            ..Default::default()
        }))
    }
    pub(super) fn pair_constructor(&mut self) -> Value {
        Value::Function(self.heap.allocate(Object {
            function: Some(Function {
                block: self.program.pair_constructor_block,
                arity: 2,
                method: true,
                captured_this: None,
            }),
            ..Default::default()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pair_components_and_class_survive_only_while_the_pair_is_rooted() {
        let program = Arc::new(Program::new(vec![vec![Instruction::Return]]));
        let mut vm = Vm::new(program);
        let first = vm.heap.allocate(Object::default());
        let second = vm.heap.allocate(Object::default());
        let pair = vm.make_pair(Value::Object(first), Value::Object(second));
        let owner = pair.as_object().unwrap();
        vm.collect(std::slice::from_ref(&pair));
        assert!(vm.heap.get(first).is_ok());
        assert!(vm.heap.get(second).is_ok());
        assert!(vm.heap.get(owner).is_ok());
        vm.collect(&[]);
        assert!(vm.heap.get(owner).is_err());
        assert!(vm.heap.get(first).is_err());
        assert!(vm.heap.get(second).is_err());
        vm.close();
        assert_eq!(vm.heap_stats().slots, 0);
    }
}
