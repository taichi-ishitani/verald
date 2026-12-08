//! `#[reg]`: a register, its fields, its value struct.

use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::parse::Parser;
use syn::spanned::Spanned;
use syn::{
    Attribute, Expr, ExprArray, Fields, GenericArgument, Ident, ItemStruct, PathArguments, Type,
    Visibility,
};

use crate::common::{
    array_type, block_type, dims, field_value_type, int, is_value_type, value_type,
};
use crate::ral;
use crate::refs::{Ref, ref_args};

/// `#[reg(..)]`'s arguments.
struct RegArgs {
    width: usize,
    rights: Ident,
    kind: RegKind,
    value: Option<Ident>,
    block: Option<Type>,
    /// An indirect register's array: its own.
    array: Vec<usize>,
    refs: Vec<Ref>,
}

/// `kind = ..`: a register type, or an indirect register.
enum RegKind {
    /// `DefaultReg`.
    Default,
    Type(Box<Type>),
    /// `kind = indirect`: a container of elements, not a register type.
    Indirect,
}

const REG_KEYS: &str = "expected `width = ..`, `rights = ..`, `kind = ..`, `value = ..`, \
                        `block = ..`, `array = [..]` or `ref(..)`";

fn reg_args(attr: TokenStream2) -> syn::Result<RegArgs> {
    let span = attr.span();
    let (mut width, mut rights, mut value, mut block, mut array) = (None, None, None, None, None);
    let mut kind = RegKind::Default;
    let mut refs = Vec::new();
    let parser = syn::meta::parser(|meta| {
        let key = meta
            .path
            .get_ident()
            .map(Ident::to_string)
            .unwrap_or_default();
        match key.as_str() {
            "width" => width = Some(int(&meta.value()?.parse()?)? as usize),
            "rights" => {
                let ident: Ident = meta.value()?.parse()?;
                let variant = match ident.to_string().as_str() {
                    "rw" => "Rw",
                    "ro" => "Ro",
                    "wo" => "Wo",
                    _ => return Err(syn::Error::new(ident.span(), "expected `rw`, `ro` or `wo`")),
                };
                rights = Some(Ident::new(variant, ident.span()));
            }
            "kind" => {
                if !matches!(kind, RegKind::Default) {
                    return Err(meta.error("one `kind = ..` only"));
                }
                let ty: Type = meta.value()?.parse()?;
                kind = if matches!(&ty, Type::Path(p) if p.path.is_ident("indirect")) {
                    RegKind::Indirect
                } else {
                    RegKind::Type(Box::new(ty))
                };
            }
            "value" => value = Some(meta.value()?.parse::<Ident>()?),
            "block" => block = Some(meta.value()?.parse::<Type>()?),
            "array" => array = Some(dims(&meta.value()?.parse::<ExprArray>()?)?),
            "ref" => refs.push(Ref::parse(meta.input)?),
            _ => return Err(meta.error(REG_KEYS)),
        }
        Ok(())
    });
    parser.parse2(attr)?;
    let width = width.ok_or_else(|| syn::Error::new(span, "`width = ..` is needed"))?;
    if width == 0 {
        return Err(syn::Error::new(span, "a width of 0"));
    }
    let indirect = matches!(kind, RegKind::Indirect);
    if array.is_some() && !indirect {
        return Err(syn::Error::new(
            span,
            "`array` is an indirect register's (`kind = indirect`); \
             an array of registers is placed by `#[addrmap(.., array = [..])]`",
        ));
    }
    if indirect && refs.is_empty() {
        return Err(syn::Error::new(
            span,
            "an indirect register's index fields are given by `ref(..)`",
        ));
    }
    Ok(RegArgs {
        width,
        rights: rights.unwrap_or_else(|| Ident::new("Rw", Span::call_site())),
        kind,
        value,
        block,
        array: array.unwrap_or_default(),
        refs,
    })
}

/// A field's reset value.
enum Reset {
    One(Expr),
    Each(Vec<Expr>),
}

/// A member of the register: a field.
struct Field {
    attrs: Vec<Attribute>,
    vis: Visibility,
    name: Ident,
    /// Its field type, as declared, without its value type.
    ty: Type,
    lsb: usize,
    width: usize,
    step: usize,
    /// `array = [n]`: one dimension.
    array: Option<usize>,
    reset: Reset,
    volatile: bool,
    refs: Vec<Ref>,
}

fn field(member: &syn::Field) -> syn::Result<Field> {
    let name = member.ident.clone().expect("named");
    let mut attrs = Vec::new();
    let mut found = None;
    for attr in &member.attrs {
        if attr.path().is_ident("field") {
            if found.replace(attr).is_some() {
                return Err(syn::Error::new(attr.span(), "one `#[field(..)]` only"));
            }
        } else {
            attrs.push(attr.clone());
        }
    }
    let attr = found
        .ok_or_else(|| syn::Error::new(member.span(), "a register's member is a `#[field(..)]`"))?;
    let (mut lsb, mut width, mut step, mut array) = (None, None, None, None);
    let mut reset = Reset::One(syn::parse_quote!(0));
    let mut volatile = false;
    let mut refs = Vec::new();
    attr.parse_nested_meta(|nested| {
        let key = nested
            .path
            .get_ident()
            .map(Ident::to_string)
            .unwrap_or_default();
        match key.as_str() {
            "lsb" => lsb = Some(int(&nested.value()?.parse()?)? as usize),
            "width" => width = Some(int(&nested.value()?.parse()?)? as usize),
            "step" => step = Some(int(&nested.value()?.parse()?)? as usize),
            "array" => {
                let a: ExprArray = nested.value()?.parse()?;
                let d = dims(&a)?;
                if d.len() != 1 {
                    return Err(syn::Error::new(
                        a.span(),
                        "a field's array has one dimension",
                    ));
                }
                array = Some(d[0]);
            }
            "reset" => {
                reset = match nested.value()?.parse::<Expr>()? {
                    Expr::Array(a) => Reset::Each(a.elems.into_iter().collect()),
                    e => Reset::One(e),
                };
            }
            "volatile" => volatile = true,
            "ref" => refs.push(Ref::parse(nested.input)?),
            _ => {
                return Err(nested.error(
                    "expected `lsb = ..`, `width = ..`, `step = ..`, `array = [..]`, \
                     `reset = ..`, `volatile` or `ref(..)`",
                ));
            }
        }
        Ok(())
    })?;
    let lsb = lsb.ok_or_else(|| syn::Error::new(attr.span(), "`lsb = ..` is needed"))?;
    let width = width.ok_or_else(|| syn::Error::new(attr.span(), "`width = ..` is needed"))?;
    if width == 0 {
        return Err(syn::Error::new(attr.span(), "a width of 0"));
    }
    if matches!(member.ty, Type::Array(_)) {
        return Err(syn::Error::new(
            member.ty.span(),
            "an arrayed field is declared by its element's type and `array = [n]`",
        ));
    }
    if step.is_some() && array.is_none() {
        return Err(syn::Error::new(attr.span(), "`step` is for an array"));
    }
    if let Reset::Each(values) = &reset
        && values.is_empty()
    {
        return Err(syn::Error::new(attr.span(), "no reset values"));
    }
    Ok(Field {
        attrs,
        vis: member.vis.clone(),
        name,
        ty: member.ty.clone(),
        lsb,
        width,
        step: step.unwrap_or(width),
        array,
        reset,
        volatile,
        refs,
    })
}

/// The field type given its value type, as its first type argument.
fn with_value(ty: &Type, value: &TokenStream2) -> syn::Result<Type> {
    let Type::Path(path) = ty else {
        return Err(syn::Error::new(ty.span(), "expected a field type"));
    };
    let mut path = path.clone();
    if path.qself.is_some() {
        return Err(syn::Error::new(ty.span(), "expected a field type"));
    }
    let segment = path.path.segments.last_mut().expect("a path");
    match &mut segment.arguments {
        PathArguments::None => {
            segment.arguments = PathArguments::AngleBracketed(syn::parse_quote!(<#value>));
        }
        PathArguments::AngleBracketed(args) => {
            if let Some(GenericArgument::Type(first)) = args.args.first()
                && is_value_type(first)
            {
                return Err(syn::Error::new(
                    first.span(),
                    "the value type is given by the field's width: leave it out",
                ));
            }
            args.args.insert(0, syn::parse_quote!(#value));
        }
        PathArguments::Parenthesized(_) => {
            return Err(syn::Error::new(ty.span(), "expected a field type"));
        }
    }
    Ok(Type::Path(path))
}

/// Each field's bits, checked against the register's width and each
/// other.
fn check_layout(fields: &[Field], width: usize) -> syn::Result<()> {
    let mut taken: Vec<(usize, usize, String, Span)> = Vec::new();
    for f in fields {
        for i in 0..f.array.unwrap_or(1) {
            let lsb = f.lsb + i * f.step;
            let msb = lsb + f.width - 1;
            let label = match f.array {
                Some(_) => format!("{}[{i}]", f.name),
                None => f.name.to_string(),
            };
            if msb >= width {
                return Err(syn::Error::new(
                    f.name.span(),
                    format!("`{label}` ([{msb}:{lsb}]) is past the register's {width} bits"),
                ));
            }
            if let Some((_, _, other, _)) = taken.iter().find(|(l, m, ..)| lsb <= *m && *l <= msb) {
                return Err(syn::Error::new(
                    f.name.span(),
                    format!("`{label}` ([{msb}:{lsb}]) overlaps `{other}`"),
                ));
            }
            taken.push((lsb, msb, label, f.name.span()));
        }
    }
    Ok(())
}

pub(crate) fn reg(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    let args = reg_args(attr)?;
    let item: ItemStruct = syn::parse2(item)?;
    if !item.generics.params.is_empty() {
        return Err(syn::Error::new(
            item.generics.span(),
            "a register has no type parameters",
        ));
    }
    let Fields::Named(named) = &item.fields else {
        return Err(syn::Error::new(
            item.span(),
            "a register is a struct with named fields",
        ));
    };
    let fields: Vec<Field> = named.named.iter().map(field).collect::<syn::Result<_>>()?;
    check_layout(&fields, args.width)?;

    let ral = ral();
    let vis = &item.vis;
    let name = &item.ident;
    let fields_name = format_ident!("{name}Fields");
    let value_name = args
        .value
        .clone()
        .unwrap_or_else(|| format_ident!("{name}Value"));
    let (docs, others): (Vec<&Attribute>, Vec<&Attribute>) =
        item.attrs.iter().partition(|a| a.path().is_ident("doc"));
    let raw = value_type(args.width, name.span())?;
    let indirect = matches!(args.kind, RegKind::Indirect);
    let kind = match &args.kind {
        RegKind::Type(ty) => quote!(#ty),
        // An indirect register's elements are ordinary registers.
        RegKind::Default | RegKind::Indirect => quote!(#ral::DefaultReg),
    };
    let rights = &args.rights;
    let width = args.width;

    let mut members = Vec::new();
    let mut states = Vec::new();
    let mut values = Vec::new();
    let mut makes = Vec::new();
    let mut visits = Vec::new();
    let mut to_words = Vec::new();
    let mut from_words = Vec::new();
    let mut binds = Vec::new();
    let top = Ident::new("top", Span::call_site());
    for f in &fields {
        if !f.refs.is_empty() {
            let fname = &f.name;
            let (refs, text) = ref_args(&f.refs, &top);
            let set = quote! {
                #ral::FieldType::set_refs(field, &refs).map_err(|error| {
                    #ral::__private::bind_error(
                        &#ral::HasFieldBase::base(field).path(),
                        #text,
                        error,
                    )
                })?;
            };
            binds.push(match f.array {
                None => quote! {{
                    let refs = #refs;
                    let field = &self.#fname;
                    #set
                }},
                Some(_) => quote! {{
                    let refs = #refs;
                    for field in &self.#fname {
                        #set
                    }
                }},
            });
        }
    }
    for f in &fields {
        let Field {
            attrs,
            vis: fvis,
            name: fname,
            lsb,
            width: fwidth,
            step,
            volatile,
            ..
        } = f;
        let vty = field_value_type(*fwidth, fname.span())?;
        let fty = with_value(&f.ty, &vty)?;
        let state = format_ident!("__verald_state_{fname}");
        let label = fname.to_string();
        let reset = match &f.reset {
            Reset::One(e) => quote!(#ral::__private::ResetValue::One((#e) as u128)),
            Reset::Each(es) => quote!(#ral::__private::ResetValue::Each({
                const RESET: &[u128] = &[#((#es) as u128),*];
                RESET
            })),
        };
        let state_ty = quote!(::core::cell::RefCell<<#fty as #ral::FieldType>::State>);
        // The field type's value type is the one given.
        let same_value = quote! {
            let _: fn(<#fty as #ral::FieldType>::Value) -> #vty = |v| v;
        };
        match f.array {
            None => {
                members.push(quote!(#(#attrs)* #fvis #fname: #fty));
                states.push(quote!(#[doc(hidden)] #state: #state_ty));
                values.push(quote!(#fvis #fname: #vty));
                makes.push(quote! {
                    #fname: {
                        #same_value
                        builder.field(#label, #lsb, #fwidth, ::core::option::Option::None, #reset)?
                    },
                    #state: ::core::default::Default::default(),
                });
                visits.push(quote!(visitor.field(&self.#fname, &self.#state, #volatile);));
                to_words
                    .push(quote!(#ral::RalValue::insert_bits(value.#fname, out, #lsb, #fwidth);));
                from_words.push(
                    quote!(#fname: <#vty as #ral::RalValue>::from_bits(words, #lsb, #fwidth)),
                );
            }
            Some(n) => {
                let member_ty = array_type(quote!(#fty), &[n]);
                let doc =
                    format!("An array of {n} fields, `{label}[i]` from bit `{lsb} + i * {step}`.");
                members.push(quote!(#(#attrs)* #[doc = #doc] #fvis #fname: #member_ty));
                let state_array = array_type(state_ty, &[n]);
                states.push(quote!(#[doc(hidden)] #state: #state_array));
                let value_array = array_type(vty.clone(), &[n]);
                values.push(quote!(#fvis #fname: #value_array));
                makes.push(quote! {
                    #fname: {
                        #same_value
                        #ral::__private::try_array(|i| {
                            builder.field(
                                #label,
                                #lsb + i * #step,
                                #fwidth,
                                ::core::option::Option::Some((i, #n)),
                                #reset,
                            )
                        })?
                    },
                    #state: ::core::array::from_fn(|_| ::core::default::Default::default()),
                });
                visits.push(quote! {
                    for (field, state) in self.#fname.iter().zip(&self.#state) {
                        visitor.field(field, state, #volatile);
                    }
                });
                to_words.push(quote! {
                    for (i, v) in value.#fname.iter().enumerate() {
                        #ral::RalValue::insert_bits(*v, out, #lsb + i * #step, #fwidth);
                    }
                });
                from_words.push(quote! {
                    #fname: ::core::array::from_fn(|i| {
                        <#vty as #ral::RalValue>::from_bits(words, #lsb + i * #step, #fwidth)
                    })
                });
            }
        }
    }

    // The register's own references: its register type's, or an indirect
    // register's index fields.
    let (reg_refs, reg_text) = ref_args(&args.refs, &top);
    if !indirect && !args.refs.is_empty() {
        binds.push(quote! {{
            let refs = #reg_refs;
            #ral::RegType::set_refs(kind, &refs).map_err(|error| {
                #ral::__private::bind_error(#ral::HasRegBase::base(kind).name(), #reg_text, error)
            })?;
        }});
    }
    let has_refs = !args.refs.is_empty() || fields.iter().any(|f| !f.refs.is_empty());
    let block = args.block.as_ref().map(block_type);
    let bind = match &block {
        Some((block, generics)) => quote! {
            impl<#generics> #ral::__private::RegBind<#block> for #fields_name {
                #[allow(unused_variables)]
                fn __bind(
                    &self,
                    kind: &<Self as #ral::Reg>::Kind,
                    top: &#block,
                ) -> ::core::result::Result<(), #ral::BuildError> {
                    #(#binds)*
                    ::core::result::Result::Ok(())
                }
            }
        },
        None if has_refs => {
            return Err(syn::Error::new(
                name.span(),
                "a register with references names the block their paths start from \
                 (`#[reg(.., block = ..)]`)",
            ));
        }
        None => quote! {
            impl #ral::__private::RefFree for #fields_name {}

            impl<VeraldTop: ?Sized> #ral::__private::RegBind<VeraldTop> for #fields_name {
                fn __bind(
                    &self,
                    _: &<Self as #ral::Reg>::Kind,
                    _: &VeraldTop,
                ) -> ::core::result::Result<(), #ral::BuildError> {
                    ::core::result::Result::Ok(())
                }
            }
        },
    };
    let alias = if indirect {
        let (block, generics) = block.as_ref().expect("refs need a block");
        let element = quote!(#ral::IndirectElement<#fields_name>);
        let container = array_type(element.clone(), &args.array);
        let element_alias = (!args.array.is_empty()).then(|| {
            let element_name = format_ident!("{name}Element");
            let doc = format!("An element of [`{name}`], an ordinary register.");
            quote! {
                #[doc = #doc]
                #vis type #element_name = #element;
            }
        });
        quote! {
            #(#docs)*
            #vis type #name = #ral::Indirect<#container>;

            #element_alias

            impl<#generics> #ral::__private::Bind<#block> for #name {
                fn __bind(&self, top: &#block) -> ::core::result::Result<(), #ral::BuildError> {
                    let refs = #reg_refs;
                    self.__set_refs(&refs).map_err(|error| {
                        #ral::__private::bind_error(self.name(), #reg_text, error)
                    })?;
                    self.__bind_elements(top)
                }
            }
        }
    } else {
        quote! {
            #(#docs)*
            #vis type #name = #ral::Register<#fields_name>;
        }
    };

    let fields_doc = format!("The fields of [`{name}`], reached through it.");
    let value_doc = format!(
        "A value of [`{name}`]: its fields' values, for `update` and `write`, from `get` and `read`."
    );
    Ok(quote! {
        #alias

        #bind

        #[doc = #fields_doc]
        #(#others)*
        #vis struct #fields_name {
            #(#members,)*
            #(#states,)*
        }

        #[doc = #value_doc]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #vis struct #value_name {
            #(#values,)*
        }

        impl #ral::Reg for #fields_name {
            type Raw = #raw;
            type Value = #value_name;
            type Kind = #kind;
            const WIDTH: usize = #width;
            const RIGHTS: #ral::Rights = #ral::Rights::#rights;

            fn new(
                builder: &mut #ral::__private::RegBuilder,
            ) -> ::core::result::Result<Self, #ral::BuildError> {
                ::core::result::Result::Ok(#fields_name {
                    #(#makes)*
                })
            }

            fn __visit_fields<V: #ral::__private::RawFieldVisitor>(&self, visitor: &mut V) {
                #(#visits)*
            }

            #[allow(unused_variables)]
            fn value_to_words(value: &#value_name, out: &mut [u64]) {
                #(#to_words)*
            }

            #[allow(unused_variables)]
            fn value_from_words(words: &[u64]) -> #value_name {
                #value_name {
                    #(#from_words,)*
                }
            }
        }
    })
}
