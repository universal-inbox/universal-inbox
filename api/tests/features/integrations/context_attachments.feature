Feature: Attachments of a context
  A context holds an ordered list of links. A link is accepted whatever integrations are
  connected. When the integration that owns it is connected and can read it, the link shows what
  the integration knows of it. Otherwise it stays a plain link, and it never goes missing.

  Background:
    Given I am signed in
    And I own the context "Work", bound to no project

  Rule: Only http and https links are accepted

    Scenario Outline: A link with another scheme is refused
      Then adding the link "<link>" to the context "Work" is refused

      Examples:
        | link                      |
        | javascript:alert(1)       |
        | file:///etc/passwd        |
        | data:text/html,<b>x</b>   |

  Rule: A link needs no integration

    Scenario: A Notion page can be attached without Notion
      When I add the Notion page link to the context "Work"
      Then the context "Work" lists these attachments, in this order:
        | title                                                | kind | breadcrumb | url        |
        | www.notion.so/Roadmap-0123456789abcdef0123456789abcdef | Url  |            | {notion}   |

    Scenario: The title I typed is shown as plain text
      When I add the link "https://example.com/doc" to the context "Work", titled "<b>My *doc*</b>"
      Then the context "Work" lists these attachments, in this order:
        | title            | kind | breadcrumb | url                     |
        | <b>My *doc*</b>  | Url  |            | https://example.com/doc |

  Rule: A link the connected integration can read shows what it knows

    Scenario: A Notion page shows its real title and where it sits
      Given I am connected to Notion, syncing only my mentions
      And Notion shares the page "Roadmap", under the page "Team"
      When I add the Notion page link to the context "Work"
      Then the context "Work" lists these attachments, in this order:
        | title   | kind           | breadcrumb | url      |
        | Roadmap | ThirdPartyItem | Team       | {notion} |

    Scenario Outline: A Notion page shows its icon when the icon is an emoji or an outside image
      Given I am connected to Notion, syncing only my mentions
      And Notion shares the page "Roadmap", under the page "Team", with <icon> as its icon
      When I add the Notion page link to the context "Work"
      Then the Notion page attached to the context "Work" shows <shown>

      Examples:
        | icon                     | shown             |
        | a map emoji              | the map emoji     |
        | an outside image         | the outside image |
        | a Notion-hosted image    | no icon           |
        | a javascript: image link | no icon           |

    Scenario: A Notion page without an icon is enriched with no icon
      Given I am connected to Notion, syncing only my mentions
      And Notion shares the page "Roadmap", under the page "Team"
      When I add the Notion page link to the context "Work"
      Then the context "Work" lists these attachments, in this order:
        | title   | kind           | breadcrumb | url      |
        | Roadmap | ThirdPartyItem | Team       | {notion} |
      And the Notion page attached to the context "Work" shows no icon

    Scenario: A page the integration cannot read stays a plain link
      Given I am connected to Notion, syncing only my mentions
      And Notion does not share that page with my integration
      When I add the Notion page link to the context "Work"
      Then the context "Work" lists these attachments, in this order:
        | title                                                   | kind | breadcrumb | url      |
        | www.notion.so/Roadmap-0123456789abcdef0123456789abcdef  | Url  |            | {notion} |

  Rule: Connecting and disconnecting never loses a link

    Scenario: The next sync of a newly connected integration enriches the existing links
      Given I add the Notion page link to the context "Work"
      And I am connected to Notion, syncing only my mentions
      And Notion shares the page "Roadmap", under the page "Team"
      And Notion has no other page
      When I sync my Notion notifications, which finds no page
      Then the context "Work" lists these attachments, in this order:
        | title   | kind           | breadcrumb | url      |
        | Roadmap | ThirdPartyItem | Team       | {notion} |

    Scenario: Disconnecting the integration gives the links back as plain links
      Given I am connected to Notion, syncing only my mentions
      And Notion shares the page "Roadmap", under the page "Team"
      And I add the Notion page link to the context "Work", titled "The roadmap"
      When I disconnect Notion
      Then the context "Work" lists these attachments, in this order:
        | title       | kind | breadcrumb | url      |
        | The roadmap | Url  |            | {notion} |

    Scenario: A page that stops being shared goes back to a plain link on the next sync
      Given I am connected to Notion, syncing only my mentions
      And Notion shares the page "Roadmap", under the page "Team"
      And I add the Notion page link to the context "Work"
      And Notion does not share that page with my integration
      And Notion has no other page
      When I sync my Notion notifications, which finds no page
      Then the context "Work" lists these attachments, in this order:
        | title                                                   | kind | breadcrumb | url      |
        | www.notion.so/Roadmap-0123456789abcdef0123456789abcdef  | Url  |            | {notion} |

  Rule: The order is stable and mine to change

    Scenario: Links keep the order they were added in, until I reorder them
      When I add the link "https://example.com/a" to the context "Work"
      And I add the link "https://example.com/b" to the context "Work"
      And I add the link "https://example.com/c" to the context "Work"
      Then the context "Work" lists these attachments, in this order:
        | title           | kind | breadcrumb | url                   |
        | example.com/a   | Url  |            | https://example.com/a |
        | example.com/b   | Url  |            | https://example.com/b |
        | example.com/c   | Url  |            | https://example.com/c |
      When I put the attachments of the context "Work" in this order: "https://example.com/c, https://example.com/a, https://example.com/b"
      Then the context "Work" lists these attachments, in this order:
        | title           | kind | breadcrumb | url                   |
        | example.com/c   | Url  |            | https://example.com/c |
        | example.com/a   | Url  |            | https://example.com/a |
        | example.com/b   | Url  |            | https://example.com/b |
      And putting only the first attachment of the context "Work" in an order is refused

  Rule: A provider that fails is not a reason to change a link

    Scenario: A new link stays a plain link when the provider fails
      Given I am connected to Notion, syncing only my mentions
      And Notion fails with a server error on that page
      When I add the Notion page link to the context "Work"
      Then the context "Work" lists these attachments, in this order:
        | title                                                   | kind | breadcrumb | url      |
        | www.notion.so/Roadmap-0123456789abcdef0123456789abcdef  | Url  |            | {notion} |

    Scenario: An enriched link keeps what it shows when the provider is down during a sync
      Given I am connected to Notion, syncing only my mentions
      And Notion shares the page "Roadmap", under the page "Team"
      And I add the Notion page link to the context "Work"
      And Notion fails with a server error on that page
      And Notion has no other page
      When I sync my Notion notifications, which finds no page
      Then the context "Work" lists these attachments, in this order:
        | title   | kind           | breadcrumb | url      |
        | Roadmap | ThirdPartyItem | Team       | {notion} |

    Scenario: An enriched link keeps its breadcrumb when only a parent page fails during a sync
      Given I am connected to Notion, syncing only my mentions
      And Notion shares the page "Roadmap", under the page "Team"
      And I add the Notion page link to the context "Work"
      And Notion shares the page "Roadmap" but fails with a server error on its parent page
      And Notion has no other page
      When I sync my Notion notifications, which finds no page
      Then the context "Work" lists these attachments, in this order:
        | title   | kind           | breadcrumb | url      |
        | Roadmap | ThirdPartyItem | Team       | {notion} |

  Rule: A task holds links like a context does

    Scenario: A link on a task is listed in order, reordered and removed
      Given I am connected to Todoist
      And a Todoist task called "Plan"
      When I add the link "https://example.com/a" to the task "Plan"
      And I add the link "https://example.com/b" to the task "Plan"
      Then the task "Plan" lists these attachments, in this order:
        | title         | kind | breadcrumb | url                   |
        | example.com/a | Url  |            | https://example.com/a |
        | example.com/b | Url  |            | https://example.com/b |
      When I put the attachments of the task "Plan" in this order: "https://example.com/b, https://example.com/a"
      Then the task "Plan" lists these attachments, in this order:
        | title         | kind | breadcrumb | url                   |
        | example.com/b | Url  |            | https://example.com/b |
        | example.com/a | Url  |            | https://example.com/a |
      When I remove the link "https://example.com/b" from the task "Plan"
      Then the task "Plan" lists these attachments, in this order:
        | title         | kind | breadcrumb | url                   |
        | example.com/a | Url  |            | https://example.com/a |

    Scenario: A link on a completed task is still listed and can still be added
      Given I am connected to Todoist
      And I have a done Todoist task "Old plan"
      When I add the link "https://example.com/a" to the task "Old plan"
      And I add the link "https://example.com/b" to the task "Old plan"
      Then the task "Old plan" lists these attachments, in this order:
        | title         | kind | breadcrumb | url                   |
        | example.com/a | Url  |            | https://example.com/a |
        | example.com/b | Url  |            | https://example.com/b |

  Rule: Attachments are mine alone, and I can remove them

    Scenario: A link I remove is gone, and nobody else can touch my links
      When I add the link "https://example.com/a" to the context "Work"
      And I add the link "https://example.com/b" to the context "Work"
      Then another user is refused every operation on the attachments of the context "Work"
      When I remove the link "https://example.com/a" from the context "Work"
      Then the context "Work" lists these attachments, in this order:
        | title         | kind | breadcrumb | url                   |
        | example.com/b | Url  |            | https://example.com/b |
