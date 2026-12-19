Feature: The context REST API
  The web app and the MCP server read and write contexts, their attachments and their note over
  REST. Each context tells what a client may write to it, from the same rules as the writes: the
  provider owns the name, the parent and the archive state of a synced context.

  Background:
    Given I am signed in
    And I am connected to Todoist
    And these Todoist projects are mirrored as contexts:
      | id | name    | state    | parent |
      | W  | Work    | active   |        |
      | A  | Archive | archived |        |
      | L  | Launch  | active   | W      |
    And I own the context "Home", bound to no project
    And I own the context "Kitchen", under the context "Home"

  Rule: The tree reconstructs with no orphan parent

    Scenario: The whole tree, with what each context lets me write
      When I list my contexts through the API
      Then the app answers 200
      And the tree I got is:
        | name    | parent | status   | mirrored from | can rename | can move | create goes to | create blocked |
        | Work    |        | Active   | Todoist       | no         | no       | Todoist        | no             |
        | Archive |        | Archived | Todoist       | no         | no       |                | yes            |
        | Launch  | Work   | Active   | Todoist       | no         | no       | Todoist        | no             |
        | Home    |        | Active   |               | yes        | yes      | Local          | no             |
        | Kitchen | Home   | Active   |               | yes        | yes      | Local          | no             |
      And every parent in the tree I got is in it
      And the answer is not cached

    Scenario: A status filter keeps the archived parent of an active context
      When I archive my context "Home" through the API
      And I list my contexts with the status "Active" through the API
      Then the tree I got names "Work, Launch, Home, Kitchen"
      And every parent in the tree I got is in it

  Rule: Universal Inbox archives only the contexts it owns

    Scenario: A local context is archived, then unarchived
      When I archive my context "Home" through the API
      Then the app answers 200
      And my context "Home" is Archived
      And my context "Kitchen" is Active
      When I unarchive my context "Home" through the API
      Then the app answers 200
      And my context "Home" is Active

    Scenario: A synced context is archived in Todoist only
      When I archive my context "Work" through the API
      Then the app answers 409, with the message "‘Work’ is synced from Todoist, which owns whether it is archived. Archive or unarchive it in Todoist and the change will show here after the next sync."
      When I unarchive my context "Archive" through the API
      Then the app answers 409, with the message "‘Archive’ is synced from Todoist, which owns whether it is archived. Archive or unarchive it in Todoist and the change will show here after the next sync."
      And my context "Work" is Active
      And my context "Archive" is Archived

  Rule: A tombstone can be kept as a local context

    Scenario: The tombstone becomes a local context that Universal Inbox owns
      Given the context "Work" is tombstoned
      When I keep my context "Work" as local through the API
      Then the app answers 200
      And my context "Work" is Active, and bound to no project
      When I rename my context "Work" to "Old work"
      Then the app answers 200

    Scenario: A kept tombstone leaves a synced parent for the root
      Given the context "Launch" is tombstoned
      When I keep my context "Launch" as local through the API
      Then the app answers 200
      And my context "Launch" has no parent

    Scenario: A context still synced is not kept as local
      When I keep my context "Work" as local through the API
      Then the app answers 409, with the message "‘Work’ is not a deleted project, so there is nothing to keep as a local project."

  Rule: The detail of a context holds everything in it

    Scenario: Its attachments, its tasks and its note
      Given a Todoist task called "Plan"
      And my tasks are all bound to the context "Home"
      And I add the link "https://example.com/doc" to the context "Home"
      And I save the note of the context "Home" with the sample "markdown"
      When I get my context "Home" through the API
      Then the app answers 200
      And the context I got is "Home", with the task "Plan", the link "https://example.com/doc" and the note sample "markdown"
      And the answer is not cached

  Rule: Attachments work the same on a context and on a task

    Scenario Outline: Links are added, edited, moved, reordered and removed
      Given a Todoist task called "Plan"
      When I add the link "https://example.com/a" to the <kind> "<name>" through the API
      Then the app answers 201
      When I add the link "https://example.com/b" to the <kind> "<name>" through the API
      And I set the title of the link "https://example.com/b" of the <kind> "<name>" to "Bee" through the API
      Then the app answers 200
      When I move the link "https://example.com/b" of the <kind> "<name>" to the position 0 through the API
      Then the <kind> "<name>" lists "Bee, example.com/a" through the API
      When I put the links of the <kind> "<name>" in this order through the API: "https://example.com/a, https://example.com/b"
      Then the app answers 204
      When I change the link "https://example.com/a" of the <kind> "<name>" to "https://example.com/c" through the API
      Then the app answers 200
      When I remove the link "https://example.com/b" of the <kind> "<name>" through the API
      Then the app answers 204
      And the <kind> "<name>" lists "example.com/c" through the API

      Examples:
        | kind    | name |
        | context | Home |
        | task    | Plan |

    Scenario: A link with another scheme is refused on edit too
      Given I add the link "https://example.com/a" to the context "Home"
      When I change the link "https://example.com/a" of the context "Home" to "javascript:alert(1)" through the API
      Then the app answers 400
      And the context "Home" lists "example.com/a" through the API

  Rule: The note is reachable for every context, whatever its status

    Scenario Outline: The note of a <status> context is saved and read
      When the context "Work" becomes <status>
      And I save the note of the context "Work" with the sample "markdown" through the API
      Then the app answers 200
      And the note of the context "Work" reads back as the sample "markdown" through the API

      Examples:
        | status     |
        | archived   |
        | tombstoned |

    Scenario: A note at the size limit is saved, one byte more is refused
      When I save the note of the context "Home" with the sample "the size limit" through the API
      Then the app answers 200
      And the note of the context "Home" reads back as the sample "the size limit" through the API
      When I save the note of the context "Home" with the sample "over the size limit" through the API
      Then the app answers 400

  Rule: A search to navigate finds every context

    Scenario: Navigating finds what is not a task destination
      When I search my contexts through the API to navigate
      Then the search found "Archive, Home, Kitchen, Work, Launch"
      And the search found "Archive" blocked for creation, and "Home" creating locally
      When I search my contexts through the API for a task destination
      Then the search found "Work, Launch"

  Rule: Another user reaches none of my contexts

    Scenario: Every route on my context, my task and my link is refused to another user
      Given a Todoist task called "Plan"
      And I add the link "https://example.com/doc" to the context "Home"
      When another user calls every route on my context "Home", my task "Plan" and my link "https://example.com/doc"
      Then every call was refused with 400, as not found
      And my context "Home" is Active
      And the context "Home" lists "example.com/doc" through the API
      And the note of the context "Home" reads back as the sample "empty" through the API
