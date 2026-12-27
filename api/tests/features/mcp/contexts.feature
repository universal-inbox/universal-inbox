Feature: Contexts through MCP
  An AI client reads and writes the contexts of a user through MCP tools: the tree, one context with
  everything it holds, a new context, a link on a context or a task, the note, an archive. The tools
  follow the same ownership rules as the REST API: the provider owns what it mirrors.

  Background:
    Given I am signed in
    And I have an API token
    And I am connected to Todoist
    And these Todoist projects are mirrored as contexts:
      | id | name   | state  | parent |
      | W  | Work   | active |        |
      | L  | Launch | active | W      |
    And I own the context "Home", bound to no project
    And I own the context "Kitchen", under the context "Home"

  Rule: The tree reconstructs with no orphan parent

    Scenario: Each context of the tree names a parent that is in it, and says what it holds
      Given a Todoist task called "Plan"
      And my tasks are all bound to the context "Home"
      And I add the link "https://example.com/doc" to the context "Home"
      When I list my contexts through MCP
      Then the MCP tree includes "Work, Launch, Home, Kitchen"
      And every parent in the MCP tree is in it
      And the MCP tree shows "Home" holding 1 attachment and 1 active task
      And the MCP tree shows "Kitchen" holding 0 attachments and 0 active tasks
      And the MCP tree shows "Work" as mirrored from Todoist

  Rule: One context comes with everything it holds

    Scenario: Its attachments, its tasks and its note
      Given a Todoist task called "Plan"
      And my tasks are all bound to the context "Home"
      And I add the link "https://example.com/doc" to the context "Home"
      And I save the note of the context "Home" with the sample "markdown"
      When I get my context "Home" through MCP
      Then the MCP context is "Home", with the task "Plan", the link "https://example.com/doc" and the note sample "markdown"

  Rule: A context is created where its parent lets it

    Scenario: A local context is created under a local context
      When I create through MCP the context "Pantry" under my context "Kitchen"
      Then the MCP answer is the context "Pantry", under "Kitchen" and bound to no project

    Scenario: Under a mirrored context, the project is created in Todoist first
      Given Todoist creates the project "Sprint" under the project "W" as "S", once
      When I create through MCP the context "Sprint" under my context "Work"
      Then the MCP answer is the context "Sprint", under "Work" and mirrored from the Todoist project "S"

    Scenario: A project Todoist refuses to create is reported with a message for the user
      Given Todoist answers the creation of a project with an HTTP error
      When I create through MCP the context "Sprint" under my context "Work"
      Then the MCP tool failed with the message "Couldn’t create ‘Sprint’ in Todoist, so nothing was created here. Please try again."
      And I have no context named "Sprint"

    Scenario: A TickTick folder is refused while Todoist is the context provider
      When I create through MCP the TickTick folder "Trips"
      Then the MCP tool failed with the message "Folders are TickTick folders, and TickTick isn’t your context provider. Create a context instead."
      And I have no context named "Trips"

  Rule: A link is attached to a context or to a task

    Scenario Outline: A link is added to a <kind>
      Given a Todoist task called "Plan"
      When I add through MCP the link "https://example.com/a" to the <kind> "<name>"
      Then the MCP answer is the link "https://example.com/a", attached to the <kind> "<name>"
      And the <kind> "<name>" lists "example.com/a" through the API

      Examples:
        | kind    | name |
        | context | Home |
        | task    | Plan |

    Scenario: A link names exactly one context or task
      Given a Todoist task called "Plan"
      When I add through MCP the link "https://example.com/a" to both the context "Home" and the task "Plan"
      Then the MCP call is rejected as invalid parameters
      When I add through MCP the link "https://example.com/a" to nothing
      Then the MCP call is rejected as invalid parameters

  Rule: Each context has exactly one note

    Scenario: Writing the note twice replaces the body of the same note
      When I write through MCP the note of the context "Home" with the sample "markdown"
      And I write through MCP the note of the context "Home" with the sample "emoji"
      Then the MCP answer is the note of the context "Home", reading the sample "emoji"
      When I read through MCP the note of the context "Home"
      Then the MCP answer is the note of the context "Home", reading the sample "emoji"

  Rule: Universal Inbox archives only the contexts it owns

    Scenario: A local context is archived
      When I archive through MCP my context "Home"
      Then the MCP answer is the context "Home", Archived
      And my context "Kitchen" is Active

    Scenario: A synced context is archived in Todoist only
      When I archive through MCP my context "Work"
      Then the MCP tool failed with the message "‘Work’ is synced from Todoist, which owns whether it is archived. Archive or unarchive it in Todoist and the change will show here after the next sync."
      And my context "Work" is Active

  Rule: Activating a context is not available yet

    Scenario: Activating a context does nothing and says so
      When I activate through MCP my context "Home"
      Then the MCP answer says the context was not activated
