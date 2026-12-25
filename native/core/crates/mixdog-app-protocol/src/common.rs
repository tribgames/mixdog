//! The method tables (P §2.2 `common`, SPEC R19): one row per method with
//! `name, params, result, scope (P §7.1), class (RL §4.1), mutation (P §9),
//! origins (DS §4.2)`. The macros below generate the typed message enums,
//! the static spec tables and, with the `codegen` feature, the type visitors used by `export`.

#[doc(hidden)]
#[macro_export]
macro_rules! __delivery {
    () => {
        None
    };
    (thread) => {
        Some($crate::common::Delivery::Thread)
    };
    (app) => {
        Some($crate::common::Delivery::App)
    };
    (connection) => {
        Some($crate::common::Delivery::Connection)
    };
    (scoped(Any)) => {
        Some($crate::common::Delivery::AnyScoped)
    };
    (scoped($kind:ident)) => {
        Some($crate::common::Delivery::Scoped($crate::v2::feed::ScopedFeedKind::$kind))
    };
}

pub use mixdog_app_wire::common::*;

/// Why a JSON-RPC request did not decode into a typed request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestDecodeError {
    /// `-32601 methodNotFound`.
    MethodNotFound(String),
    /// `-32602 invalidParams`.
    InvalidParams { method: &'static str, detail: String },
}

impl RequestDecodeError {
    pub fn into_error_data(self) -> crate::error::ErrorData {
        match self {
            Self::MethodNotFound(method) => crate::error::ErrorData::MethodNotFound { method },
            Self::InvalidParams { method, detail } => crate::error::ErrorData::InvalidParams { path: format!("{method}.params"), expected: detail },
        }
    }
}

#[doc(hidden)]
#[macro_export]
macro_rules! __wire_path {
    ($field:ident) => {{
        const BYTES: [u8; $crate::common::wire_path_len(stringify!($field))] = $crate::common::wire_path(stringify!($field));
        const PATH: &str = match ::core::str::from_utf8(&BYTES) {
            Ok(path) => path,
            Err(_) => panic!("field names are ASCII"),
        };
        PATH
    }};
}

#[doc(hidden)]
#[macro_export]
macro_rules! __scope_rule {
    (none) => {
        $crate::common::ScopeRule::None
    };
    (global($key:literal)) => {
        $crate::common::ScopeRule::Global { key: $key }
    };
    (shared_read($key:literal)) => {
        $crate::common::ScopeRule::SharedRead { key: $key }
    };
    (thread($field:ident)) => {
        $crate::common::ScopeRule::Thread { field: $crate::__wire_path!($field) }
    };
    (thread_or_global($field:ident, $key:literal)) => {
        $crate::common::ScopeRule::ThreadOrGlobal { field: $crate::__wire_path!($field), key: $key }
    };
    (thread_or_shared_read($field:ident, $key:literal)) => {
        $crate::common::ScopeRule::ThreadOrSharedRead { field: $crate::__wire_path!($field), key: $key }
    };
    (thread_or_none($field:ident)) => {
        $crate::common::ScopeRule::ThreadOrNone { field: $crate::__wire_path!($field) }
    };
    (keyed($namespace:literal, $field:ident)) => {
        $crate::common::ScopeRule::Keyed { namespace: $namespace, field: $crate::__wire_path!($field) }
    };
    (keyed_text($namespace:literal, $field:ident, $maximum:literal)) => {
        $crate::common::ScopeRule::Keyed { namespace: $namespace, field: $crate::__wire_path!($field) }
    };
    (browser_input($namespace:literal, $field:ident)) => {
        $crate::common::ScopeRule::Keyed { namespace: $namespace, field: $crate::__wire_path!($field) }
    };
    (process($field:ident)) => {
        $crate::common::ScopeRule::Process { field: $crate::__wire_path!($field) }
    };
    (terminal($field:ident)) => {
        $crate::common::ScopeRule::Terminal { field: $crate::__wire_path!($field) }
    };
    (terminal_or_none($field:ident)) => {
        $crate::common::ScopeRule::TerminalOrNone { field: $crate::__wire_path!($field) }
    };
    (fs_watch($field:ident)) => {
        $crate::common::ScopeRule::FsWatch { field: $crate::__wire_path!($field) }
    };
    (fuzzy($field:ident)) => {
        $crate::common::ScopeRule::FuzzySession { field: $crate::__wire_path!($field) }
    };
    (mcp_oauth($field:ident)) => {
        $crate::common::ScopeRule::McpOauth { field: $crate::__wire_path!($field) }
    };
    (repo($field:ident)) => {
        $crate::common::ScopeRule::Repo { field: $crate::__wire_path!($field) }
    };
    (channel_call) => {
        $crate::common::ScopeRule::ChannelCall
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __scope_expr {
    ($p:ident, none) => {
        None
    };
    ($p:ident, global($key:literal)) => {
        Some($crate::common::SerializationScope::Global($key))
    };
    ($p:ident, shared_read($key:literal)) => {
        Some($crate::common::SerializationScope::GlobalSharedRead($key))
    };
    ($p:ident, thread($field:ident)) => {
        Some($crate::common::SerializationScope::Thread { thread_id: $p.$field.clone() })
    };
    ($p:ident, thread_or_global($field:ident, $key:literal)) => {
        Some(match &$p.$field {
            Some(thread_id) => $crate::common::SerializationScope::Thread { thread_id: thread_id.clone() },
            None => $crate::common::SerializationScope::Global($key),
        })
    };
    ($p:ident, thread_or_shared_read($field:ident, $key:literal)) => {
        match &$p.$field {
            Some(_) => None,
            None => Some($crate::common::SerializationScope::GlobalSharedRead($key)),
        }
    };
    ($p:ident, thread_or_none($field:ident)) => {
        $p.$field.as_ref().map(|thread_id| $crate::common::SerializationScope::Thread { thread_id: thread_id.clone() })
    };
    ($p:ident, keyed($namespace:literal, $field:ident)) => {
        Some($crate::common::SerializationScope::Keyed { namespace: $namespace, key: $p.$field.to_string() })
    };
    // A raw argument the owner checks as Node's `requiredString`: keyed by the text it acts on; one it refuses joins no queue.
    ($p:ident, keyed_text($namespace:literal, $field:ident, $maximum:literal)) => {
        $crate::common::required_text($p.$field.as_ref(), $maximum)
            .map(|key| $crate::common::SerializationScope::Keyed { namespace: $namespace, key: key.to_owned() })
    };
    // Keyed by the page an `input` action drives; every other action joins no queue.
    ($p:ident, browser_input($namespace:literal, $field:ident)) => {
        $crate::common::browser_input_page(&$p.action, $p.$field.as_ref())
            .map(|page| $crate::common::SerializationScope::Keyed { namespace: $namespace, key: page.to_owned() })
    };
    ($p:ident, process($field:ident)) => {
        Some($crate::common::SerializationScope::Process { process_handle: $p.$field.to_string() })
    };
    ($p:ident, terminal($field:ident)) => {
        Some($crate::common::SerializationScope::Terminal { tab_id: $p.$field.to_string() })
    };
    ($p:ident, terminal_or_none($field:ident)) => {
        $p.$field.as_ref().map(|tab_id| $crate::common::SerializationScope::Terminal { tab_id: tab_id.to_string() })
    };
    ($p:ident, fs_watch($field:ident)) => {
        Some($crate::common::SerializationScope::FsWatch { watch_id: $p.$field.to_string() })
    };
    ($p:ident, fuzzy($field:ident)) => {
        Some($crate::common::SerializationScope::FuzzySession { session_id: $p.$field.to_string() })
    };
    ($p:ident, mcp_oauth($field:ident)) => {
        Some($crate::common::SerializationScope::McpOauth { server_name: $p.$field.to_string() })
    };
    ($p:ident, repo($field:ident)) => {
        $crate::common::repository_cwd($p.$field.as_ref()).map(|root| $crate::common::SerializationScope::Repo { root: root.to_owned() })
    };
    ($p:ident, channel_call) => {
        Some(match $p.thread_id() {
            Some(thread_id) => $crate::common::SerializationScope::Thread { thread_id },
            None => $crate::common::SerializationScope::ChannelClient,
        })
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __mutation {
    (none) => {
        $crate::common::Mutation::None
    };
    (op($domain:ident)) => {
        $crate::common::Mutation::Op($crate::common::OpDomain::$domain)
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __op_expr {
    ($p:ident, $scope:expr, none) => {{
        let _ = $scope;
        None
    }};
    ($p:ident, $scope:expr, op($domain:ident)) => {{
        let op_id = $crate::common::HasOpId::op_id($p);
        let scope = match $scope {
            Some($crate::common::SerializationScope::Thread { thread_id }) => $crate::common::OpScope::Thread(thread_id),
            _ => $crate::common::OpScope::Domain($crate::common::OpDomain::$domain),
        };
        Some((scope, op_id))
    }};
}

/// Generates `ClientRequest`, `CLIENT_METHODS` and the client-method helpers.
#[macro_export]
macro_rules! client_request_definitions {
    ($(
        $(#[doc = $doc:literal])*
        $variant:ident => $wire:literal {
            params: $params:ty,
            result: $result:ty,
            scope: $scope_kind:ident $( ( $($scope_args:tt)* ) )?,
            class: $class:ident,
            mutation: $mut_kind:ident $( ( $mut_domain:ident ) )?,
            origins: [$($origin:ident),*],
        }
    ),* $(,)?) => {
        /// Request from a client to the core.
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
        #[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
        #[allow(clippy::large_enum_variant)]
        #[serde(tag = "method")]
        pub enum ClientRequest {
            $(
                $(#[doc = $doc])*
                #[serde(rename = $wire)]
                #[cfg_attr(feature = "codegen", ts(rename = $wire))]
                $variant {
                    #[serde(rename = "id")]
                    request_id: $crate::rpc::RequestId,
                    params: $params,
                },
            )*
        }

        /// Every client method, in table order.
        pub static CLIENT_METHODS: &[$crate::common::MethodSpec] = &[
            $(
                $crate::common::MethodSpec {
                    method: $wire,
                    params: stringify!($params),
                    result: stringify!($result),
                    scope: $crate::__scope_rule!($scope_kind $( ( $($scope_args)* ) )?),
                    class: $crate::common::RequestClass::$class,
                    mutation: $crate::__mutation!($mut_kind $( ( $mut_domain ) )?),
                    op_scope: $crate::common::OpScopeRule::derive(
                        $crate::__scope_rule!($scope_kind $( ( $($scope_args)* ) )?),
                        $crate::__mutation!($mut_kind $( ( $mut_domain ) )?),
                    ),
                    origins: &[$($crate::common::Origin::$origin),*],
                },
            )*
        ];

        /// The row of a client method.
        pub fn client_method_spec(method: &str) -> Option<&'static $crate::common::MethodSpec> {
            CLIENT_METHODS.iter().find(|spec| spec.method == method)
        }

        impl ClientRequest {
            pub fn id(&self) -> &$crate::rpc::RequestId {
                match self { $(Self::$variant { request_id, .. } => request_id,)* }
            }

            pub fn method(&self) -> &'static str {
                match self { $(Self::$variant { .. } => $wire,)* }
            }

            pub fn spec(&self) -> &'static $crate::common::MethodSpec {
                client_method_spec(self.method()).expect("every variant has a row")
            }

            /// The serialization key of this request (P §7.1); `None` runs concurrently.
            pub fn serialization_scope(&self) -> Option<$crate::common::SerializationScope> {
                match self {
                    $(
                        Self::$variant { params, .. } => {
                            let _ = params;
                            $crate::__scope_expr!(params, $scope_kind $( ( $($scope_args)* ) )?)
                        }
                    )*
                }
            }

            /// Op scope and op id of a mutation (P §9); `None` for non-mutations.
            pub fn op(&self) -> Option<($crate::common::OpScope, &mixdog_protocol::OpId)> {
                match self {
                    $(
                        Self::$variant { params, .. } => {
                            let _ = params;
                            $crate::__op_expr!(params, self.serialization_scope(), $mut_kind $( ( $mut_domain ) )?)
                        }
                    )*
                }
            }

            /// Typed decode of a JSON-RPC request: unknown method → `methodNotFound`,
            /// schema violation → `invalidParams`.
            pub fn from_jsonrpc(
                request: $crate::rpc::JsonRpcRequest,
            ) -> Result<Self, $crate::common::RequestDecodeError> {
                let Some(spec) = client_method_spec(&request.method) else {
                    return Err($crate::common::RequestDecodeError::MethodNotFound(request.method));
                };
                let mut object = serde_json::Map::new();
                object.insert("id".to_owned(), serde_json::to_value(&request.id).expect("id serializes"));
                object.insert("method".to_owned(), serde_json::Value::String(request.method));
                if let Some(params) = request.params {
                    object.insert("params".to_owned(), params);
                }
                serde_json::from_value(serde_json::Value::Object(object)).map_err(|error| {
                    $crate::common::RequestDecodeError::InvalidParams {
                        method: spec.method,
                        detail: error.to_string(),
                    }
                })
            }
        }

        /// Visits params and result types of every client method.
        #[cfg(feature = "codegen")]
        pub fn visit_client_methods(visitor: &mut impl $crate::export::MethodTypeVisitor) {
            $( visitor.visit::<$params, $result>($wire); )*
        }
    };
}

/// Generates a notification enum, its spec table and type visitor.
#[macro_export]
macro_rules! notification_definitions {
    (
        enum $enum_name:ident;
        table $table:ident;
        visit $visit_fn:ident;
        $(
            $(#[doc = $doc:literal])*
            $variant:ident => $wire:literal ($params:ty) $(@ $delivery:ident $( ( $kind:ident ) )?)?
        ),* $(,)?
    ) => {
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
        #[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
        #[allow(clippy::large_enum_variant)]
        #[serde(tag = "method", content = "params")]
        pub enum $enum_name {
            $(
                $(#[doc = $doc])*
                #[serde(rename = $wire)]
                #[cfg_attr(feature = "codegen", ts(rename = $wire))]
                $variant($params),
            )*
        }

        pub static $table: &[$crate::common::NotificationSpec] = &[
            $(
                $crate::common::NotificationSpec {
                    method: $wire,
                    params: stringify!($params),
                    delivery: $crate::__delivery!($( $delivery $( ( $kind ) )? )?),
                },
            )*
        ];

        impl $enum_name {
            pub fn method(&self) -> &'static str {
                match self { $(Self::$variant(_) => $wire,)* }
            }
        }

        #[cfg(feature = "codegen")]
        pub fn $visit_fn(visitor: &mut impl $crate::export::NotificationTypeVisitor) {
            $( visitor.visit::<$params>($wire); )*
        }
    };
}

/// Generates `ServerRequest` (core → client), its spec table and visitor.
#[macro_export]
macro_rules! server_request_definitions {
    ($(
        $(#[doc = $doc:literal])*
        $variant:ident => $wire:literal {
            params: $params:ty,
            result: $result:ty,
            requires: $requires:expr,
        }
    ),* $(,)?) => {
        /// Request from the core to a client.
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
        #[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
        #[allow(clippy::large_enum_variant)]
        #[serde(tag = "method")]
        pub enum ServerRequest {
            $(
                $(#[doc = $doc])*
                #[serde(rename = $wire)]
                #[cfg_attr(feature = "codegen", ts(rename = $wire))]
                $variant {
                    #[serde(rename = "id")]
                    request_id: $crate::rpc::RequestId,
                    params: $params,
                },
            )*
        }

        pub static SERVER_REQUESTS: &[$crate::common::ServerRequestSpec] = &[
            $(
                $crate::common::ServerRequestSpec {
                    method: $wire,
                    params: stringify!($params),
                    result: stringify!($result),
                    requires: $requires,
                },
            )*
        ];

        impl ServerRequest {
            pub fn id(&self) -> &$crate::rpc::RequestId {
                match self { $(Self::$variant { request_id, .. } => request_id,)* }
            }

            pub fn method(&self) -> &'static str {
                match self { $(Self::$variant { .. } => $wire,)* }
            }

            /// The initialize capability whose holder the request is sent to (`ServerRequestSpec::requires`); `None` for a
            /// request offered to every eligible connection.
            pub fn requires(&self) -> Option<&'static str> {
                match self { $(Self::$variant { .. } => $requires,)* }
            }
        }

        #[cfg(feature = "codegen")]
        pub fn visit_server_requests(visitor: &mut impl $crate::export::MethodTypeVisitor) {
            $( visitor.visit::<$params, $result>($wire); )*
        }
    };
}
