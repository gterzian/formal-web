/// <https://infra.spec.whatwg.org/#code-unit>
pub(crate) type CodeUnit = u16;

/// <https://infra.spec.whatwg.org/#string>
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct InfraString(Vec<CodeUnit>);

impl InfraString {
    pub(crate) fn new(code_units: Vec<CodeUnit>) -> Self {
        Self(code_units)
    }

    pub(crate) fn code_units(&self) -> &[CodeUnit] {
        &self.0
    }

    pub(crate) fn into_code_units(self) -> Vec<CodeUnit> {
        self.0
    }
}
