#include <glib.h>
#include <libxml/HTMLparser.h>
#include <libxml/tree.h>

static gboolean tagged(xmlNode *node, const char *name) {
    return xmlStrcasecmp(node->name, BAD_CAST name) == 0;
}

static gboolean omitted(xmlNode *node) {
    return tagged(node, "head") || tagged(node, "script") || tagged(node, "style") || tagged(node, "noscript") ||
        tagged(node, "nav") || tagged(node, "aside") || tagged(node, "footer") ||
        tagged(node, "form") || tagged(node, "svg") || xmlHasProp(node, BAD_CAST "hidden");
}

static xmlNode *article_root(xmlNode *node) {
    for (; node; node = node->next) {
        if (node->type != XML_ELEMENT_NODE || omitted(node)) continue;
        if (tagged(node, "article") || tagged(node, "main")) return node;
        xmlNode *found = article_root(node->children);
        if (found) return found;
    }
    return NULL;
}

static void extract(xmlNode *node, GString *output, gboolean pre) {
    for (; node && output->len < 12000; node = node->next) {
        if (node->type == XML_TEXT_NODE && node->content) {
            for (const char *cursor = (const char *)node->content; *cursor && output->len < 12000;
                    cursor = g_utf8_next_char(cursor)) {
                gunichar character = g_utf8_get_char_validated(cursor, -1);
                if (character == (gunichar)-1 || character == (gunichar)-2) break;
                if (pre && (character == '\n' || character == '\t' || character == ' ')) {
                    g_string_append_unichar(output, character);
                } else if (g_unichar_isspace(character)) {
                    if (output->len && !g_ascii_isspace(output->str[output->len - 1]))
                        g_string_append_c(output, ' ');
                } else if (!g_unichar_iscntrl(character)) {
                    g_string_append_unichar(output, character);
                }
            }
        } else if (node->type == XML_ELEMENT_NODE && !omitted(node)) {
            gboolean block = tagged(node, "p") || tagged(node, "li") || tagged(node, "br") ||
                tagged(node, "h1") || tagged(node, "h2") || tagged(node, "h3") ||
                tagged(node, "h4") || tagged(node, "h5") || tagged(node, "h6") || tagged(node, "pre");
            if (block && output->len && output->str[output->len - 1] != '\n')
                g_string_append_c(output, '\n');
            extract(node->children, output, pre || tagged(node, "pre"));
            if (block && output->len && output->str[output->len - 1] != '\n')
                g_string_append_c(output, '\n');
        }
    }
}

char *article_text(const char *bytes, int length, char **title) {
    *title = NULL;
    htmlDocPtr document = htmlReadMemory(bytes, length, NULL, NULL,
        HTML_PARSE_NONET | HTML_PARSE_NOERROR | HTML_PARSE_NOWARNING);
    if (!document) return NULL;
    GString *output = g_string_sized_new(1024);
    xmlNode *root = xmlDocGetRootElement(document);
    for (xmlNode *head = root ? root->children : NULL; head; head = head->next) {
        if (head->type != XML_ELEMENT_NODE || !tagged(head, "head")) continue;
        for (xmlNode *node = head->children; node; node = node->next) {
            if (node->type != XML_ELEMENT_NODE || !tagged(node, "title")) continue;
            xmlChar *name = xmlNodeGetContent(node);
            if (name) {
                *title = g_strndup((const char *)name, 512);
                xmlFree(name);
            }
            break;
        }
        break;
    }
    xmlNode *article = article_root(root);
    extract(article ? article->children : root, output, FALSE);
    xmlFreeDoc(document);
    return g_string_free(output, FALSE);
}
