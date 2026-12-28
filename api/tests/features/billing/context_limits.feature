Feature: The context limit of the Free plan
  A Free user keeps a limited number of active contexts that Universal Inbox owns. Contexts mirrored
  from a task manager don't count. Any write that would make one more active is refused with an
  upgrade prompt, whether it comes from the web app, the REST API or MCP.

  Background:
    Given the Free plan limits the contexts
    And I am signed in
    And I have an API token
    And I am connected to Todoist
    And these Todoist projects are mirrored as contexts:
      | id | name   | state  | parent |
      | W  | Work   | active |        |
      | L  | Launch | active | W      |
    And I own the context "Home", bound to no project

  Rule: Only the active contexts Universal Inbox owns count

    Scenario: A second local context is created, a third is refused
      When I create the context "Garden" under my context "Home"
      Then the app answers 201
      When I create the context "Office" under my context "Home"
      Then the app answers 402, asking to upgrade past 2 active contexts

    Scenario: A context under a mirrored parent is a Todoist project, and is not limited
      Given I own the context "Garden", bound to no project
      And Todoist creates the project "Sprint" under the project "W" as "S", once
      When I create the context "Sprint" under my context "Work"
      Then the app answers 201
      And the context I created is named "Sprint", under "Work", and bound to the Todoist project "S"

    Scenario: A context at the root is a Todoist project, and is not limited
      Given I own the context "Garden", bound to no project
      And Todoist creates the project "Errands" at the root as "E", once
      When I create the context "Errands"
      Then the app answers 201

    Scenario: An archived context frees its place
      Given I own the context "Garden", bound to no project
      When I archive my context "Home" through the API
      And I create the context "Office" under my context "Garden"
      Then the app answers 201

  Rule: Bringing a context back counts as one more

    Scenario: Unarchiving a context at the limit is refused
      Given I own the context "Garden", bound to no project
      When I archive my context "Home" through the API
      And I create the context "Office" under my context "Garden"
      And I unarchive my context "Home" through the API
      Then the app answers 402, asking to upgrade past 2 active contexts
      And my context "Home" is Archived

    Scenario: Unarchiving a context that is already active keeps its own error at the limit
      Given I own the context "Garden", bound to no project
      When I unarchive my context "Home" through the API
      Then the app answers 400

    Scenario: Keeping a deleted project as a local context at the limit is refused
      Given I own the context "Garden", bound to no project
      And the context "Work" is tombstoned
      When I keep my context "Work" as local through the API
      Then the app answers 402, asking to upgrade past 2 active contexts
      And my context "Work" is Tombstoned

  Rule: MCP clients get the same limit

    Scenario: Creating a context through MCP at the limit fails with the upgrade prompt
      Given I own the context "Garden", bound to no project
      When I create through MCP the context "Office" under my context "Home"
      Then the MCP tool failed with the message "Payment required: Free plan allows at most 2 active contexts. Archive one or upgrade to keep adding contexts."

  Rule: Paid users and test users are not limited

    Scenario: A Paid user creates a third local context
      Given I am on the Paid plan
      And I own the context "Garden", bound to no project
      When I create the context "Office" under my context "Home"
      Then the app answers 201

    Scenario: A test user creates a third local context
      Given my account is a testing account
      And I own the context "Garden", bound to no project
      When I create the context "Office" under my context "Home"
      Then the app answers 201
