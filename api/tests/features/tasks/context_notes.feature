Feature: The note of a context
  Every context has exactly one markdown note, created with the context, that needs no setup.
  Universal Inbox owns its body: it is saved whole, the last save wins, and it comes back
  byte for byte. The note outlives the status of its context.

  Background:
    Given I am signed in
    And I own the context "Work", bound to no project

  Rule: A context has a note from the moment it is created

    Scenario: A new context has an empty local note
      Then the note of the context "Work" is empty and local

  Rule: The body comes back byte for byte

    Scenario Outline: A saved body is read back unchanged
      When I save the note of the context "Work" with the sample "<sample>"
      Then the note of the context "Work" reads back as the sample "<sample>"

      Examples:
        | sample            |
        | empty             |
        | trailing newline  |
        | windows newlines  |
        | emoji             |
        | markdown          |
        | raw html          |
        | the size limit    |

    Scenario: Saving the same body again changes nothing
      When I save the note of the context "Work" with the sample "markdown"
      And I save the note of the context "Work" with the sample "markdown"
      Then the note of the context "Work" reads back as the sample "markdown"

    Scenario: The last save wins
      When I save the note of the context "Work" with the sample "markdown"
      And I save the note of the context "Work" with the sample "emoji"
      Then the note of the context "Work" reads back as the sample "emoji"

    Scenario: A body over the size limit is refused and the note is kept
      Given I save the note of the context "Work" with the sample "markdown"
      When I save the note of the context "Work" with the sample "over the size limit"
      Then saving the note was refused as invalid input
      And the note of the context "Work" reads back as the sample "markdown"

  Rule: The note stays readable and editable whatever the status of its context

    Scenario Outline: The note of an archived or tombstoned context
      Given these Todoist projects are mirrored as contexts:
        | id | name | state  | parent |
        | P  | Plan | active |        |
      And I save the note of the context "Plan" with the sample "markdown"
      When the context "Plan" becomes <change>
      Then the note of the context "Plan" reads back as the sample "markdown"
      When I save the note of the context "Plan" with the sample "emoji"
      Then the note of the context "Plan" reads back as the sample "emoji"

      Examples:
        | change     |
        | archived   |
        | tombstoned |

  Rule: No context can be stored without a note

    Scenario: A context inserted without its note is refused at commit
      Then a context stored without a note is refused

  Rule: A note belongs to its user

    Scenario: Another user can neither read nor edit my note
      When another user reads the note of my context "Work"
      Then the note was not found
      When another user saves the note of my context "Work"
      Then the note was not found
      When another user saves an oversized note in my context "Work"
      Then the note was not found
      And the note of the context "Work" is empty and local

  Rule: The body is never written to the audit log

    Scenario: Saving a note records that a body is set, not what it says
      When I save the note of the context "Work" with the sample "markdown"
      Then the audit log of the context "Work" records the note as set, without its body
