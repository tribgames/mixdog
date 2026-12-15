pub use mixdog_tools::connector_instructions::{ConnectorAccount, accounts_of_instructions, connector_accounts_instructions};

#[cfg(test)]
mod tests {
    use super::*;

    fn acct(email: &str, note: Option<&str>) -> ConnectorAccount {
        ConnectorAccount { email: email.into(), note: note.map(String::from) }
    }

    #[test]
    fn single_and_multiple_account_lines() {
        assert_eq!(connector_accounts_instructions(&[acct("", None)]), None);
        assert_eq!(connector_accounts_instructions(&[acct("a@x.com", None), acct("", None)]).unwrap(), "Accounts: a@x.com. `account` may be left out.");
        assert_eq!(
            connector_accounts_instructions(&[acct("a@x.com", None), acct("b@x.com", Some("needs sign-in"))]).unwrap(),
            "Accounts: a@x.com, b@x.com (needs sign-in). `account` picks one; left out, a call uses the account used last, and its result names it."
        );
    }

    #[test]
    fn addresses_round_trip_without_notes() {
        let text = connector_accounts_instructions(&[acct("a@x.com", Some("n")), acct("b@x.com", None)]).unwrap();
        assert_eq!(accounts_of_instructions(&text), vec!["a@x.com", "b@x.com"]);
        assert!(accounts_of_instructions("nothing").is_empty());
    }
}
