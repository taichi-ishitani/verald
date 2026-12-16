//! Parsing the fields of a signal struct (`#[input]`, `#[output]`,
//! `#[modport]`, `#[clock]`, `#[reset]`, `#[constant]`) and the
//! code shared by the structs generated over them: `#[clocking]` in the
//! testbench's macros, assertion blocks in the assertions'.

use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::spanned::Spanned;
use syn::{Attribute, Expr, Field, Fields, Ident, ItemStruct, LitInt, Type};

/// The role a field attribute gives a field.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Input,
    Output,
    Modport,
    /// The block's clock (`#[clock] clk: Clock`).
    Clock,
    /// The block's reset (`#[reset] rst: Reset`).
    Reset,
    /// A value given once, at the start (`#[constant] limit: u32`).
    Constant,
}

pub struct FieldSpec {
    pub ident: Ident,
    pub ty: Type,
    pub role: Role,
    /// The member name the field binds to.
    pub name: String,
    /// An output's initial value (`#[output(init = ..)]`), driven by `init`,
    /// or a constant's default (`#[constant(default = ..)]`).
    pub init: Option<Expr>,
    /// A modport's members' initial values (`#[modport(init(valid = false))]`),
    /// driven by `init`.
    pub modport_init: Vec<(Ident, Expr)>,
    /// A constant's declared ranges (`#[constant(range = 1..=16)]`), or its
    /// members' (`#[constant(range(max_wait = 1..=16))]`).
    pub ranges: Vec<MemberRange>,
}

/// The range declared for a constant's member, by its path in the constant
/// (`burst.len`), empty for the constant itself.
pub struct MemberRange {
    pub member: Vec<Ident>,
    pub min: LitInt,
    pub max: LitInt,
}

/// The name of the hidden field generated code keeps its state in.
pub const HIDDEN: &str = "__verald";

/// Removes the role attribute of each field and returns the fields' specs.
pub fn take_fields(item: &mut ItemStruct, roles: &[Role]) -> syn::Result<Vec<FieldSpec>> {
    let Fields::Named(fields) = &mut item.fields else {
        return Err(syn::Error::new(
            item.span(),
            "expected a struct with named fields",
        ));
    };
    let mut specs = Vec::new();
    for field in fields.named.iter_mut() {
        specs.push(take_role(field, roles)?.into_field(field));
    }
    Ok(specs)
}

/// The initial value of `#[output(init = ..)]`.
fn init_arg(attr: &Attribute) -> syn::Result<Expr> {
    attr.parse_args_with(|input: ParseStream| {
        let key: Ident = input.parse()?;
        if key != "init" {
            return Err(syn::Error::new(key.span(), "expected `init = <value>`"));
        }
        input.parse::<syn::Token![=]>()?;
        input.parse()
    })
}

/// The arguments of `#[constant(default = .., range = ..)]`: the default,
/// and the range of the constant or (`range(a = .., b.c = ..)`) of its
/// members.
#[derive(Default)]
struct ConstantArgs {
    default: Option<Expr>,
    ranges: Vec<MemberRange>,
}

impl Parse for ConstantArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut args = ConstantArgs::default();
        while !input.is_empty() {
            let key: Ident = input.parse()?;
            let twice = match key.to_string().as_str() {
                "default" => {
                    input.parse::<syn::Token![=]>()?;
                    args.default.replace(input.parse()?).is_some()
                }
                "range" => {
                    let given = !args.ranges.is_empty();
                    if input.peek(syn::token::Paren) {
                        let content;
                        syn::parenthesized!(content in input);
                        member_ranges(&content, &mut args.ranges)?;
                    } else {
                        input.parse::<syn::Token![=]>()?;
                        args.ranges.push(member_range(Vec::new(), input)?);
                    }
                    given
                }
                _ => {
                    return Err(syn::Error::new(
                        key.span(),
                        "expected `default = <value>`, `range = m..=n` or \
                         `range(member = m..=n, ..)`",
                    ));
                }
            };
            if twice {
                return Err(syn::Error::new(
                    key.span(),
                    format!("`{key}` is given twice"),
                ));
            }
            if input.is_empty() {
                break;
            }
            input.parse::<syn::Token![,]>()?;
        }
        Ok(args)
    }
}

/// `a = m..=n, b.c = m..=n`.
pub fn member_ranges(input: ParseStream, ranges: &mut Vec<MemberRange>) -> syn::Result<()> {
    while !input.is_empty() {
        let member: Vec<Ident> =
            syn::punctuated::Punctuated::<Ident, syn::Token![.]>::parse_separated_nonempty(input)?
                .into_iter()
                .collect();
        if ranges.iter().any(|r| r.member == member) {
            return Err(syn::Error::new(
                member[0].span(),
                "the member's range is given twice",
            ));
        }
        input.parse::<syn::Token![=]>()?;
        ranges.push(member_range(member, input)?);
        if input.is_empty() {
            break;
        }
        input.parse::<syn::Token![,]>()?;
    }
    Ok(())
}

/// `m..=n`, of integer literals.
fn member_range(member: Vec<Ident>, input: ParseStream) -> syn::Result<MemberRange> {
    let form = |e: syn::Error| syn::Error::new(e.span(), "a range is `m..=n`, of integer literals");
    let min: LitInt = input.parse().map_err(form)?;
    input.parse::<syn::Token![..=]>().map_err(form)?;
    let max: LitInt = input.parse().map_err(form)?;
    if min.base10_parse::<u128>()? > max.base10_parse::<u128>()? {
        return Err(syn::Error::new(min.span(), "an empty range"));
    }
    Ok(MemberRange { member, min, max })
}

/// The initial values of `#[modport(init(a = .., b = ..))]`.
struct ModportInit {
    members: Vec<(Ident, Expr)>,
}

impl Parse for ModportInit {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let key: Ident = input.parse()?;
        if key != "init" {
            return Err(syn::Error::new(
                key.span(),
                "expected `init(member = <value>, ..)`",
            ));
        }
        let content;
        syn::parenthesized!(content in input);
        let mut members = Vec::new();
        while !content.is_empty() {
            let member: Ident = content.parse()?;
            content.parse::<syn::Token![=]>()?;
            let expr: Expr = content.parse()?;
            if members.iter().any(|(m, _): &(Ident, Expr)| *m == member) {
                return Err(syn::Error::new(
                    member.span(),
                    format!("`{member}` is given twice"),
                ));
            }
            members.push((member, expr));
            if content.is_empty() {
                break;
            }
            content.parse::<syn::Token![,]>()?;
        }
        Ok(ModportInit { members })
    }
}

/// A field's role, and the arguments of its attribute, as [`FieldSpec`]
/// holds them.
struct RoleSpec {
    role: Role,
    init: Option<Expr>,
    modport_init: Vec<(Ident, Expr)>,
    ranges: Vec<MemberRange>,
}

impl RoleSpec {
    fn into_field(self, field: &Field) -> FieldSpec {
        let ident = field.ident.clone().expect("named field");
        FieldSpec {
            name: ident.unraw().to_string(),
            ident,
            ty: field.ty.clone(),
            role: self.role,
            init: self.init,
            modport_init: self.modport_init,
            ranges: self.ranges,
        }
    }
}

/// Removes the tagged fields of a struct and returns their specs, leaving
/// the fields without a role attribute (an assertion block's auxiliary
/// state) in the struct.
pub fn take_tagged_fields(item: &mut ItemStruct, roles: &[Role]) -> syn::Result<Vec<FieldSpec>> {
    let Fields::Named(fields) = &mut item.fields else {
        return Err(syn::Error::new(
            item.span(),
            "expected a struct with named fields",
        ));
    };
    let mut specs = Vec::new();
    let mut rest = syn::punctuated::Punctuated::new();
    for mut field in std::mem::take(&mut fields.named) {
        match field_role(&mut field, roles)? {
            Some(spec) => specs.push(spec.into_field(&field)),
            None => rest.push(field),
        }
    }
    fields.named = rest;
    Ok(specs)
}

fn take_role(field: &mut Field, roles: &[Role]) -> syn::Result<RoleSpec> {
    field_role(field, roles)?.ok_or_else(|| {
        let names: Vec<&str> = roles
            .iter()
            .map(|role| match role {
                Role::Input => "`#[input]`",
                Role::Output => "`#[output]`",
                Role::Modport => "`#[modport]`",
                Role::Clock => "`#[clock]`",
                Role::Reset => "`#[reset]`",
                Role::Constant => "`#[constant]`",
            })
            .collect();
        let expected = match names.split_last() {
            Some((last, [])) => last.to_string(),
            Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
            None => String::new(),
        };
        syn::Error::new(field.span(), format!("the field needs {expected}"))
    })
}

/// Removes the field's role attribute and returns the role with the
/// attribute's arguments; `None` for a field with none.
fn field_role(field: &mut Field, roles: &[Role]) -> syn::Result<Option<RoleSpec>> {
    let mut role = None;
    let mut init = None;
    let mut modport_init = Vec::new();
    let mut ranges = Vec::new();
    let mut rest = Vec::new();
    for attr in field.attrs.drain(..) {
        let this = [
            ("input", Role::Input),
            ("output", Role::Output),
            ("modport", Role::Modport),
            ("clock", Role::Clock),
            ("reset", Role::Reset),
            ("constant", Role::Constant),
        ]
        .into_iter()
        .find(|(name, role)| attr.path().is_ident(name) && roles.contains(role))
        .map(|(_, role)| role);
        match this {
            Some(this) => {
                if this == Role::Output && matches!(attr.meta, syn::Meta::List(_)) {
                    init = Some(init_arg(&attr)?);
                } else if this == Role::Constant && matches!(attr.meta, syn::Meta::List(_)) {
                    let args = attr.parse_args::<ConstantArgs>()?;
                    init = args.default;
                    ranges = args.ranges;
                } else if this == Role::Modport && matches!(attr.meta, syn::Meta::List(_)) {
                    modport_init = attr.parse_args::<ModportInit>()?.members;
                } else {
                    attr.meta.require_path_only()?;
                }
                if role.replace(this).is_some() {
                    return Err(syn::Error::new(attr.span(), "a field takes one role"));
                }
            }
            None => rest.push(attr),
        }
    }
    field.attrs = rest;
    Ok(role.map(|role| RoleSpec {
        role,
        init,
        modport_init,
        ranges,
    }))
}

/// Binds the fields' values: an output's initial value where it has one
/// (taken as the value last driven, so it is not driven until `init` or a
/// change), else zeros. `members` holds the bound members.
pub fn initial_values(specs: &[&FieldSpec]) -> Vec<TokenStream2> {
    specs
        .iter()
        .map(|f| {
            let (ident, ty) = (&f.ident, &f.ty);
            let local = format_ident!("__verald_v_{}", ident.unraw());
            match &f.init {
                Some(expr) => quote! {
                    let #local: #ty = #expr;
                    members.#ident.assume(&#local);
                },
                None => quote!(let #local: #ty = ::core::default::Default::default();),
            }
        })
        .collect()
}

/// Assigns and drives the initial values of the outputs that have one;
/// `force` names the host layer's `force_variable`.
pub fn init_body(specs: &[&FieldSpec], hidden: &Ident, force: &TokenStream2) -> Vec<TokenStream2> {
    specs
        .iter()
        .filter_map(|f| {
            let (ident, ty) = (&f.ident, &f.ty);
            let expr = f.init.as_ref()?;
            Some(quote! {
                self.#ident = { let v: #ty = #expr; v };
                #force(&mut self.#hidden.#ident, &self.#ident);
            })
        })
        .collect()
}

pub fn check_plain(attr: &TokenStream2, item: &ItemStruct, what: &str) -> syn::Result<()> {
    if !attr.is_empty() {
        return Err(syn::Error::new(
            attr.span(),
            format!("`#[{what}]` takes no arguments"),
        ));
    }
    if !item.generics.params.is_empty() {
        return Err(syn::Error::new(
            item.generics.span(),
            format!("a {what} struct cannot be generic"),
        ));
    }
    Ok(())
}

/// Adds the hidden field holding the bound members.
pub fn push_hidden_field(item: &mut ItemStruct, ty: &Ident) {
    let Fields::Named(fields) = &mut item.fields else {
        unreachable!("checked by take_fields");
    };
    let hidden = Ident::new(HIDDEN, Span::call_site());
    fields.named.push(syn::parse_quote! {
        #[doc(hidden)]
        #hidden: #ty
    });
}

/// The name of the method that reads one field of a modport.
pub fn load_method(field: &str) -> Ident {
    format_ident!("__verald_load_{}", field)
}
